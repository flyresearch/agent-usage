use super::{metered::*, *};
use serde_json::json;

#[derive(Default)]
pub(super) struct Chat {
    session: Option<String>,
    revisions: BTreeMap<String, usize>,
}

impl Chat {
    pub(super) fn read_gemini(
        &mut self,
        reader: impl BufRead,
        out: &mut Parsed,
        a: &ModelResolver<'_>,
    ) -> Result<()> {
        for item in serde_json::Deserializer::from_reader(reader).into_iter::<Value>() {
            let v = match item {
                Ok(v) if v.is_object() => v,
                Err(e) if e.is_eof() => {
                    out.coverage.pending_files = 1;
                    break;
                }
                _ => return Err(Error("invalid_json")),
            };
            if let Some(id) = text(&v["sessionId"]) {
                self.session = Some(id.to_owned())
            }
            if let Some(messages) = v.get("messages") {
                for m in messages.as_array().ok_or(Error("invalid_json"))? {
                    self.message(out, a, m, false)?
                }
            } else {
                self.message(out, a, &v, false)?
            }
        }
        Ok(())
    }
    pub(super) fn qwen(
        &mut self,
        out: &mut Parsed,
        a: &ModelResolver<'_>,
        v: &Value,
    ) -> Result<()> {
        if let Some(id) = text(&v["sessionId"]) {
            self.session = Some(id.to_owned())
        }
        self.message(out, a, v, true)
    }
    fn message(
        &mut self,
        out: &mut Parsed,
        a: &ModelResolver<'_>,
        v: &Value,
        qwen: bool,
    ) -> Result<()> {
        let (role, field, keys) = if qwen {
            (
                "assistant",
                "usageMetadata",
                [
                    "promptTokenCount",
                    "candidatesTokenCount",
                    "cachedContentTokenCount",
                    "thoughtsTokenCount",
                    "toolUsePromptTokenCount",
                    "totalTokenCount",
                ],
            )
        } else {
            (
                "gemini",
                "tokens",
                ["input", "output", "cached", "thoughts", "tool", "total"],
            )
        };
        let u = &v[field];
        if v["type"] != role {
            if !u.is_null() || v.get("stats").is_some() {
                out.coverage.unclassified_usage_records += 1
            }
            return Ok(());
        }
        if u.is_null() {
            out.coverage.unclassified_usage_records += 1;
            return Ok(());
        }
        let id = text(&v["id"])
            .or_else(|| text(&v["uuid"]))
            .or_else(|| text(&v["messageId"]));
        if id.is_none() && (self.session.is_none() || text(&v["timestamp"]).is_none()) {
            out.coverage.missing_identity_records += 1;
            return Ok(());
        }
        let identity = if id.is_some() {
            json!([role, self.session, id])
        } else {
            json!([role, self.session, v["timestamp"]])
        };
        let [input, output, cached, thinking, tool, total] = keys;
        let mut known = keys.to_vec();
        if qwen {
            known.extend([
                "promptTokensDetails",
                "candidatesTokensDetails",
                "cacheTokensDetails",
                "trafficType",
            ])
        }
        unknown_fields(u, &known, &mut out.coverage);
        let cache = number(u, cached, false)?;
        let mut t = Tokens {
            input: number(u, input, true)?,
            output: number(u, output, true)?,
            reasoning: number(u, thinking, false)?,
            ..Default::default()
        };
        let prompt = t.input;
        t.input = t
            .input
            .checked_add(number(u, tool, false)?)
            .ok_or(Error("token_overflow"))?;
        let inclusive = t.total()?;
        let included = if u.get(total).is_some() {
            let n = number(u, total, true)?;
            if n == inclusive {
                true
            } else if inclusive.checked_add(cache) == Some(n) {
                false
            } else {
                out.coverage.unclassified_usage_records += 1;
                return Ok(());
            }
        } else if qwen || cache == 0 {
            true
        } else {
            out.coverage.unclassified_usage_records += 1;
            return Ok(());
        };
        if included {
            if cache > prompt {
                return Err(Error("invalid_token_field"));
            }
            t.input -= cache;
        }
        t.cache_read = cache;
        emit(
            out,
            a,
            identity,
            text(&v["model"]),
            &v["timestamp"],
            t,
            MessageCount::one(),
        )?;
        // Gemini's JSONL recorder rewrites a message under the same id.
        if !qwen {
            let last = out.records.len() - 1;
            let key = out.records[last].key.clone();
            if let Some(index) = self.revisions.get(&key) {
                let updated = out.records.pop().unwrap();
                let old = &mut out.records[*index];
                if old.model_key != updated.model_key
                    || old.tokens.total()? > updated.tokens.total()?
                {
                    return Err(Error("conflicting_replay"));
                }
                *old = updated;
            } else {
                self.revisions.insert(key, last);
            }
        }
        Ok(())
    }
}
