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
        let id = &meta["eventId"];
        if text(id).is_none() && !id.is_u64() {
            out.coverage.missing_identity_records += 1;
            return Ok(());
        }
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
        for (model, t, part) in parts {
            let messages = if let Some(n) = part.get("modelCalls") {
                MessageCount {
                    known: n.as_u64().ok_or(Error("invalid_token_field"))?,
                    complete: true,
                }
            } else {
                MessageCount::default()
            };
            emit(
                out,
                a,
                json!(["grok", p["sessionId"], id, model]),
                model,
                time,
                t,
                messages,
            )?;
        }
        Ok(())
    }
}
