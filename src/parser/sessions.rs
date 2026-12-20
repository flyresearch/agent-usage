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
    let mut mirrors = Mirrors::default();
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
                "kimi-jsonl" => kimi(&mut out, a, &v, file_key, &mut mirrors)?,
                "qwen-jsonl" => chat.qwen(&mut out, a, &v)?,
                "grok-jsonl" => grok_state.event(&mut out, a, &v)?,
                _ => unreachable!(),
            }
        }
    }
    out.coverage.unclassified_usage_records +=
        mirrors.ends.difference(&mirrors.billed).count() as u64;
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

#[derive(Default)]
struct Mirrors {
    ends: BTreeSet<String>,
    billed: BTreeSet<String>,
}

// step.end can precede usage.record. Match within this wire only and never
// treat an unpaired step as an additional billable call.
fn mirror_key(v: &Value) -> Option<String> {
    let ids = ["turnId", "requestId", "stepId", "messageId"].map(|k| &v[k]);
    if !ids.iter().any(|id| valid_id(id)) {
        return None;
    }
    Some(hash(
        json!([v["sessionId"], v["agentId"], ids, v["usage"]])
            .to_string()
            .as_bytes(),
    ))
}

fn valid_id(v: &Value) -> bool {
    text(v).is_some() || v.is_u64()
}

fn kimi(
    out: &mut Parsed,
    a: &ModelResolver<'_>,
    v: &Value,
    file_key: &str,
    mirrors: &mut Mirrors,
) -> Result<()> {
    let m = &v["message"];
    let p = &m["payload"];
    let (u, key, model, time, fields) = if m["type"] == "StatusUpdate" {
        if p["token_usage"].is_null() {
            return Ok(());
        }
        let Some(id) = text(&p["message_id"]) else {
            out.coverage.missing_identity_records += 1;
            return Ok(());
        };
        let time = v["timestamp"]
            .as_f64()
            .map(|s| json!((s * 1000.) as i64))
            .unwrap_or_default();
        (
            &p["token_usage"],
            json!(["kimi", id]),
            text(&p["model"]),
            time,
            [
                "input_other",
                "input_cache_read",
                "input_cache_creation",
                "output",
            ],
        )
    } else if v["type"] == "usage.record" {
        if v["usageScope"] != "turn" {
            out.coverage.unclassified_usage_records += 1;
            return Ok(());
        }
        let ids = [
            "eventId",
            "id",
            "messageId",
            "requestId",
            "turnId",
            "stepId",
        ]
        .map(|k| &v[k]);
        if !ids.iter().any(|id| valid_id(id)) && v["time"].is_null() {
            out.coverage.missing_identity_records += 1;
            return Ok(());
        }
        if let Some(key) = mirror_key(v) {
            mirrors.billed.insert(key);
        }
        let scope = if valid_id(&v["sessionId"]) {
            v["sessionId"].clone()
        } else {
            json!(file_key)
        };
        let raw = text(&v["model"]);
        let model = raw.map(|m| {
            if a.aliases.contains_key(m) {
                m
            } else {
                m.strip_prefix("kimi-code/").unwrap_or(m)
            }
        });
        (
            &v["usage"],
            json!(["kimi-code", scope, v["agentId"], ids, v["time"]]),
            model,
            v["time"].clone(),
            [
                "inputOther",
                "inputCacheRead",
                "inputCacheCreation",
                "output",
            ],
        )
    } else {
        if v["type"] == "step.end" && !v["usage"].is_null() {
            if let Some(key) = mirror_key(v) {
                mirrors.ends.insert(key);
            } else {
                out.coverage.unclassified_usage_records += 1;
            }
        } else if !v["usage"].is_null() || !p["token_usage"].is_null() {
            out.coverage.unclassified_usage_records += 1
        }
        return Ok(());
    };
    unknown_fields(u, &fields, &mut out.coverage);
    let t = Tokens {
        input: number(u, fields[0], true)?,
        cache_read: number(u, fields[1], false)?,
        cache_write: number(u, fields[2], false)?,
        output: number(u, "output", true)?,
        reasoning: 0,
    };
    emit(out, a, key, model, &time, t, MessageCount::one())
}
