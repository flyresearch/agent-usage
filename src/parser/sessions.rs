use super::{metered::*, *};
use serde_json::json;

pub(super) fn parse(
    mut reader: impl BufRead,
    adapter: &str,
    a: &ModelResolver<'_>,
    file_key: &str,
) -> Result<Parsed> {
    let mut out = Parsed::default();
    let mut line = String::new();
    let mut session = None;
    let mut ide_models = BTreeMap::new();
    let mut wire = kimi::Wire::default();
    let mut grok_state = grok::State::default();
    let mut chat = chats::Chat::default();
    if adapter == "gemini-chats" {
        // Gemini writes both multiline documents and streams of JSON objects.
        chat.read_gemini(reader, &mut out, a)?;
    } else {
        loop {
            line.clear();
            if reader
                .read_line(&mut line)
                .map_err(|_| Error("source_unreadable"))?
                == 0
            {
                break;
            }
            let s = line.trim_start_matches('\u{feff}').trim();
            if s.is_empty() {
                continue;
            }
            let v: Value = match serde_json::from_str(s) {
                Ok(v) => v,
                Err(e) if e.is_eof() && !line.ends_with('\n') => {
                    out.coverage.pending_files = 1;
                    break;
                }
                Err(_) => return Err(Error("invalid_jsonl")),
            };
            if !v.is_object() {
                return Err(Error("invalid_jsonl"));
            }
            match adapter {
                "copilot-otel" => exports::copilot(&mut out, a, &v)?,
                "antigravity-jsonl" => exports::ide(&mut out, a, &v, &mut ide_models)?,
                "pi-jsonl" => pi(&mut out, a, &v, &mut session)?,
                "kimi-jsonl" => wire.event(&mut out, a, &v, file_key)?,
                "qwen-jsonl" => chat.qwen(&mut out, a, &v)?,
                "grok-jsonl" => grok_state.event(&mut out, a, &v)?,
                _ => unreachable!(),
            }
        }
    }
    wire.finish(&mut out, a)?;
    if grok_state.pending {
        out.coverage.pending_files = 1
    }
    if out.records.is_empty() {
        out.coverage.unmetered_files = 1
    }
    Ok(out)
}

fn pi(
    out: &mut Parsed,
    a: &ModelResolver<'_>,
    v: &Value,
    session: &mut Option<String>,
) -> Result<()> {
    if v["type"] == "session" {
        *session = text(&v["id"]).map(str::to_owned);
        return Ok(());
    }
    let m = &v["message"];
    if v["type"] != "message" || m["role"] != "assistant" {
        if !m["usage"].is_null() || !v["usage"].is_null() {
            out.coverage.unclassified_usage_records += 1
        }
        return Ok(());
    }
    let u = &m["usage"];
    let failed = matches!(m["stopReason"].as_str(), Some("error" | "aborted"));
    if u.is_null() {
        if failed {
            out.coverage.failed_call_records += 1
        } else {
            out.coverage.unclassified_usage_records += 1
        }
        return Ok(());
    }
    let Some(id) = text(&v["id"]) else {
        out.coverage.missing_identity_records += 1;
        return Ok(());
    };
    let time = if v["timestamp"].is_null() {
        &m["timestamp"]
    } else {
        &v["timestamp"]
    };
    let key = if let Some(response) = text(&m["responseId"]) {
        json!(["pi", m["provider"], response])
    } else if !time.is_null() {
        json!(["pi", id, time])
    } else if session.is_some() {
        json!(["pi", session, id])
    } else {
        out.coverage.missing_identity_records += 1;
        return Ok(());
    };
    let mut t = Tokens {
        input: number(u, "input", true)?,
        output: number(u, "output", true)?,
        cache_read: number(u, "cacheRead", false)?,
        cache_write: number(u, "cacheWrite", false)?,
        reasoning: 0,
    };
    unknown_fields(
        u,
        &[
            "input",
            "output",
            "cacheRead",
            "cacheWrite",
            "cacheWrite1h",
            "reasoning",
            "totalTokens",
            "cost",
        ],
        &mut out.coverage,
    );
    if u.get("totalTokens").is_some() && number(u, "totalTokens", true)? != t.total()? {
        out.coverage.unclassified_usage_records += 1;
        return Ok(());
    }
    // Pi includes reasoning and one-hour writes in their parent totals.
    // Keep known totals when a provider sends an impossible breakdown.
    let reasoning = number(u, "reasoning", false)?;
    if reasoning <= t.output {
        t.output -= reasoning;
        t.reasoning = reasoning;
    } else {
        out.coverage.unclassified_usage_records += 1;
    }
    if number(u, "cacheWrite1h", false)? > t.cache_write {
        out.coverage.invalid_cache_ttl_records += 1;
    }
    if failed && t == Tokens::default() {
        out.coverage.failed_call_records += 1;
        return Ok(());
    }
    emit(out, a, key, text(&m["model"]), time, t, MessageCount::one())
}
