use super::{metered::*, *};
use serde_json::json;

#[derive(Default)]
pub(super) struct State {
    pub pending: bool,
    model: Option<String>,
}

fn usage(u: &Value, c: &mut Coverage) -> Result<Tokens> {
    unknown_fields(
        u,
        &[
            "inputTokens",
            "outputTokens",
            "cachedReadTokens",
            "cacheCreationTokens",
            "reasoningTokens",
            "totalTokens",
            "modelCalls",
            "numTurns",
            "modelUsage",
            "apiDurationMs",
            "costUsdTicks",
        ],
        c,
    );
    let mut t = Tokens {
        input: number(u, "inputTokens", true)?,
        output: number(u, "outputTokens", true)?,
        cache_read: 0,
        cache_write: 0,
        reasoning: 0,
    };
    let base = t.total()?;
    t.cache_read = number(u, "cachedReadTokens", false)?;
    t.cache_write = number(u, "cacheCreationTokens", false)?;
    t.input = t
        .input
        .checked_sub(t.cache_read)
        .and_then(|n| n.checked_sub(t.cache_write))
        .ok_or(Error("invalid_token_field"))?;
    t.reasoning = number(u, "reasoningTokens", false)?;
    if u.get("totalTokens").is_some() {
        let n = number(u, "totalTokens", true)?;
        if n == base {
            t.output = t
                .output
                .checked_sub(t.reasoning)
                .ok_or(Error("invalid_token_field"))?
        } else if n != t.total()? {
            return Err(Error("invalid_token_field"));
        }
    } else if t.reasoning > 0 {
        return Err(Error("missing_token_field"));
    }
    Ok(t)
}

impl State {
    pub(super) fn event(
        &mut self,
        out: &mut Parsed,
        a: &ModelResolver<'_>,
        v: &Value,
    ) -> Result<()> {
        let p = &v["params"];
        let update = &p["update"];
        let meta = &p["_meta"];
        if update["sessionUpdate"] == "user_message_chunk" {
            if self.pending {
                out.coverage.unclassified_usage_records += 1
            }
            self.pending = true;
            self.model = text(&update["_meta"]["modelId"]).map(str::to_owned);
        }
        let u = &update["usage"];
        if update["sessionUpdate"] != "turn_completed" {
            if !u.is_null() {
                out.coverage.unclassified_usage_records += 1
            }
            if !meta["totalTokens"].is_null() {
                out.coverage.context_estimate_records += 1
            }
            return Ok(());
        }
        self.pending = false;
        if u.is_null() {
            out.coverage.unclassified_usage_records += 1;
            return Ok(());
        }
        let identity = |kind: &str, id: &Value| {
            (text(id).is_some() || id.is_u64()).then(|| {
                hash(
                    json!(["grok", p["sessionId"], kind, id])
                        .to_string()
                        .as_bytes(),
                )
            })
        };
        let prompt = identity("prompt", &update["prompt_id"]);
        let event = identity("event", &meta["eventId"]);
        let Some(primary) = prompt.as_ref().or(event.as_ref()) else {
            out.coverage.missing_identity_records += 1;
            return Ok(());
        };
        let time = &meta["agentTimestampMs"];
        let total = usage(u, &mut out.coverage)?;
        let mut parts = Vec::new();
        if let Some(models) = u.get("modelUsage") {
            let mut sum = Tokens::default();
            for (model, part) in models.as_object().ok_or(Error("invalid_token_field"))? {
                let t = usage(part, &mut out.coverage)?;
                sum = sum.checked_add(t)?;
                parts.push((Some(model.as_str()), t, part));
            }
            if !parts.is_empty() && sum != total {
                return Err(Error("invalid_token_field"));
            }
        }
        if parts.is_empty() {
            parts.push((
                text(&update["_meta"]["modelId"]).or(self.model.as_deref()),
                total,
                u,
            ))
        }
        let parent = calls(u)?;
        let mut known = 0u64;
        let mut minimum_missing = 0u64;
        let mut complete = true;
        let len = parts.len();
        parts.sort_by_key(|part| part.0);
        let single = parts.len() == 1;
        for (index, (model, t, part)) in parts.into_iter().enumerate() {
            let count = calls(part)?.or(if single { parent } else { None });
            let messages = if let Some(n) = count {
                if n == 0 && t != Tokens::default() {
                    return Err(Error("invalid_token_field"));
                }
                known = known
                    .checked_add(n)
                    .ok_or(Error("message_count_overflow"))?;
                MessageCount {
                    known: n,
                    complete: true,
                }
            } else {
                complete = false;
                if t != Tokens::default() {
                    minimum_missing += 1;
                }
                MessageCount::default()
            };
            emit(out, a, json!([primary, index]), model, time, t, messages)?;
        }
        if parent.is_some_and(|n| {
            n.saturating_sub(known) < minimum_missing || known > n || (complete && known != n)
        }) {
            return Err(Error("invalid_token_field"));
        }
        out.grok_turns.push(Turn { prompt, event, len });
        Ok(())
    }
}

fn calls(v: &Value) -> Result<Option<u64>> {
    v.get("modelCalls")
        .map(|n| n.as_u64().ok_or(Error("invalid_token_field")))
        .transpose()
}

// Both ids are hashed with the session. Keep the link even on warm reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Turn {
    prompt: Option<String>,
    event: Option<String>,
    len: usize,
}

#[derive(Default)]
pub(crate) struct Replays {
    aliases: BTreeMap<String, String>,
    groups: BTreeMap<String, Vec<String>>,
}
impl Replays {
    pub(crate) fn observe(&mut self, parsed: &Parsed) -> Result<()> {
        let mut pos: usize = 0;
        for turn in &parsed.grok_turns {
            let start = pos;
            if turn.len == 0 {
                return Err(Error("invalid_cache_projection"));
            }
            pos = pos
                .checked_add(turn.len)
                .ok_or(Error("invalid_cache_projection"))?;
            let rows = parsed
                .records
                .get(start..pos)
                .ok_or(Error("invalid_cache_projection"))?;
            let primary = turn
                .prompt
                .as_ref()
                .or(turn.event.as_ref())
                .ok_or(Error("invalid_cache_identity"))?;
            if let (Some(event), Some(prompt)) = (&turn.event, &turn.prompt) {
                if self
                    .aliases
                    .insert(event.clone(), prompt.clone())
                    .is_some_and(|old| old != *prompt)
                {
                    return Err(Error("conflicting_replay"));
                }
            }
            let keys = rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
            if let Some(old) = self.groups.get(primary) {
                if old != &keys {
                    return Err(Error("conflicting_replay"));
                }
            } else {
                self.groups.insert(primary.clone(), keys);
            }
        }
        if pos != parsed.records.len() {
            return Err(Error("invalid_cache_projection"));
        }
        Ok(())
    }

    // A file with event ids only can precede the file carrying prompt links.
    pub(crate) fn reconcile(
        self,
        source: usize,
        records: &mut BTreeMap<(usize, String), Record>,
    ) -> Result<()> {
        for (event, prompt) in self.aliases {
            let Some(old) = self.groups.get(&event) else {
                continue;
            };
            let new = self
                .groups
                .get(&prompt)
                .ok_or(Error("invalid_cache_identity"))?;
            if old.len() != new.len() {
                return Err(Error("conflicting_replay"));
            }
            for (k, p) in old.iter().zip(new) {
                let copy = records
                    .remove(&(source, k.clone()))
                    .ok_or(Error("invalid_cache_identity"))?;
                let kept = records
                    .get_mut(&(source, p.clone()))
                    .ok_or(Error("invalid_cache_identity"))?;
                if copy.tokens != kept.tokens
                    || copy.model_key != kept.model_key
                    || copy.messages != kept.messages
                    || copy.day != kept.day
                    || copy.hour != kept.hour
                {
                    return Err(Error("conflicting_replay"));
                }
                if copy.event_time != kept.event_time {
                    kept.event_time = None;
                }
            }
        }
        Ok(())
    }
}
