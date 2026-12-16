//! DeepSeek Harness (DSH) session-event usage.
//!
//! DSH persists zstd-compressed JSONL events per session. Completed model
//! calls in format versions 0–4 carry usage: `assistant/message` for a normal
//! step and `compaction/summary` for a summarization call. Their stable event
//! identities also match across fork and migration copies. Versions 0–3 have
//! optional cache/total fields; v4 exact-total accounting is stricter. Legacy
//! top-level `assistant/chunk` groups not claimed by a completed message are
//! exposed as failed-call gaps rather than silently discarded.
use super::*;
use chrono::Timelike;

fn usage_count(v: &Value, name: &str, required: bool) -> Result<Option<u64>> {
    match v.get(name) {
        None | Some(Value::Null) if !required => Ok(None),
        None | Some(Value::Null) => Err(Error("missing_token_field")),
        Some(value) => value.as_u64().map(Some).ok_or(Error("invalid_token_field")),
    }
}

/// Map DSH's disjoint accounting into our five mutually exclusive buckets.
///
/// DSH's inputTokens excludes both cache buckets, and reasoningTokens is a
/// subset of outputTokens. Format versions 0–3 predate the current exact-total
/// accounting and commonly omit cacheWriteTokens/totalTokens; for those
/// optional buckets absence is zero. In v4, a cache bucket is inferred zero
/// only when totalTokens proves it, otherwise the record is an unclassified
/// gap rather than a guess.
fn usage(v: &Value, cov: &mut Coverage, legacy: bool) -> Result<Option<Tokens>> {
    if !v.is_object() {
        return Err(Error("unsupported_usage_shape"));
    }
    let input = usage_count(v, "inputTokens", true)?.unwrap();
    let output = usage_count(v, "outputTokens", true)?.unwrap();
    let cache_read = usage_count(v, "cacheReadTokens", false)?;
    let cache_write = usage_count(v, "cacheWriteTokens", false)?;
    let reasoning = usage_count(v, "reasoningTokens", false)?;
    let total = usage_count(v, "totalTokens", false)?;
    unknown_fields(
        v,
        &[
            "inputTokens",
            "outputTokens",
            "totalTokens",
            "cacheReadTokens",
            "cacheWriteTokens",
            "reasoningTokens",
        ],
        cov,
    );
    if reasoning.unwrap_or(0) > output {
        return Err(Error("invalid_reasoning_subset"));
    }
    let known_prompt = input
        .checked_add(cache_read.unwrap_or(0))
        .and_then(|n| n.checked_add(cache_write.unwrap_or(0)))
        .ok_or(Error("token_overflow"))?;
    if legacy {
        let raw_total = known_prompt
            .checked_add(output)
            .ok_or(Error("token_overflow"))?;
        if let Some(total) = total {
            if total != raw_total {
                return Err(Error("invalid_reported_total"));
            }
        }
    } else if let Some(total) = total {
        if total < output {
            return Err(Error("invalid_reported_total"));
        }
        let exact_prompt = total - output;
        if exact_prompt < known_prompt {
            return Err(Error("invalid_reported_total"));
        }
        if exact_prompt == known_prompt {
            // A missing optional cache field is proven zero by the exact total.
        } else if cache_read.is_some() && cache_write.is_some() {
            return Err(Error("invalid_reported_total"));
        } else {
            return Ok(None);
        }
    } else if cache_read.is_none() || cache_write.is_none() {
        return Ok(None);
    }
    let tokens = Tokens {
        input,
        cache_read: cache_read.unwrap_or(0),
        cache_write: cache_write.unwrap_or(0),
        output: output - reasoning.unwrap_or(0),
        reasoning: reasoning.unwrap_or(0),
    };
    tokens.total()?;
    Ok(Some(tokens))
}

fn add_source_refs(v: &Value, seqs: &mut BTreeSet<i64>, ranges: &mut Vec<(i64, i64)>) -> bool {
    let Some(items) = v.get("sourceEventSeqs").and_then(Value::as_array) else {
        return false;
    };
    for item in items {
        if let Some(seq) = item.as_i64() {
            seqs.insert(seq);
        } else if let Some(pair) = item.as_array() {
            if let [start, end] = pair.as_slice() {
                if let (Some(start), Some(end)) = (start.as_i64(), end.as_i64()) {
                    if start <= end {
                        ranges.push((start, end));
                    }
                }
            }
        }
    }
    true
}

fn is_referenced(seq: i64, seqs: &BTreeSet<i64>, ranges: &[(i64, i64)]) -> bool {
    seqs.contains(&seq)
        || ranges
            .iter()
            .any(|(start, end)| *start <= seq && seq <= *end)
}

fn has_usage_like_key(v: &Value) -> bool {
    match v {
        Value::Object(map) => map.iter().any(|(key, value)| {
            key.to_ascii_lowercase().contains("usage") || has_usage_like_key(value)
        }),
        Value::Array(values) => values.iter().any(has_usage_like_key),
        _ => false,
    }
}

fn provider_label(raw: Option<&str>) -> Option<String> {
    raw.filter(|s| !s.is_empty())
        .map(|name| format!("provider-{}", &hash(name.as_bytes())[..12]))
}

fn string_field<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cursor = v;
    for key in path {
        cursor = cursor.get(*key)?;
    }
    cursor.as_str().filter(|s| !s.is_empty())
}

fn day_and_time(timestamp: Option<i64>) -> (Option<String>, Option<u8>, Option<i64>) {
    let Some(instant) = timestamp.and_then(DateTime::from_timestamp_millis) else {
        return (None, None, None);
    };
    let local = instant.with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap());
    (
        Some(local.format("%Y-%m-%d").to_string()),
        Some(local.hour() as u8),
        Some(instant.timestamp()),
    )
}

#[allow(clippy::too_many_arguments)]
fn event_key(
    kind: &str,
    stable_id: Option<&str>,
    time: Option<i64>,
    turn: Option<i64>,
    step: Option<i64>,
    provider: Option<&str>,
    raw_model: Option<&str>,
    tokens: &Tokens,
) -> String {
    if let Some(id) = stable_id {
        let material = serde_json::json!(["dsh", kind, id]);
        return hash(&serde_json::to_vec(&material).unwrap());
    }
    // A v4 event may omit the stable message id. Keep a content-derived
    // fallback that is identical in a parent and a copied fork prefix; seq is
    // deliberately absent because it is a log-local ordinal, not usage identity.
    let material = serde_json::json!([
        "dsh",
        "fallback",
        kind,
        time,
        turn,
        step,
        provider.unwrap_or(""),
        raw_model.unwrap_or(""),
        tokens.input,
        tokens.cache_read,
        tokens.cache_write,
        tokens.output,
        tokens.reasoning,
    ]);
    hash(&serde_json::to_vec(&material).unwrap())
}

fn make_record(
    key: String,
    raw_model: Option<&str>,
    raw_provider: Option<&str>,
    tokens: Tokens,
    timestamp: Option<i64>,
    aliases: &ModelResolver<'_>,
    cov: &mut Coverage,
) -> Record {
    let (day, hour, event_time) = day_and_time(timestamp);
    if event_time.is_none() {
        cov.missing_time_records += 1;
    }
    Record {
        messages: MessageCount::one(),
        key,
        model: model(raw_model, aliases, cov),
        model_key: hash(raw_model.unwrap_or("").as_bytes()),
        codex_response_model: false,
        message_key: None,
        request_present: false,
        cache_write_uncertain: false,
        claude_usage_stage: 0,
        day,
        hour,
        execution_role: None,
        event_time,
        tokens,
        interval: None,
        time_basis: None,
        usage_kind: None,
        backend: None,
        provider: provider_label(raw_provider),
    }
}

fn insert_record(seen: &mut BTreeMap<String, Record>, record: Record) -> Result<()> {
    if let Some(old) = seen.get_mut(&record.key) {
        if old.event_time != record.event_time {
            old.event_time = None;
        }
        if old.tokens != record.tokens
            || old.day != record.day
            || old.hour != record.hour
            || old.model_key != record.model_key
            || old.provider != record.provider
        {
            return Err(Error("conflicting_replay"));
        }
    } else {
        seen.insert(record.key.clone(), record);
    }
    Ok(())
}

pub(super) fn parse(
    mut reader: impl BufRead,
    aliases: &ModelResolver<'_>,
    _file_key: &str,
) -> Result<Parsed> {
    let mut out = Parsed::default();
    let mut bytes = Vec::new();
    let mut seen = BTreeMap::new();
    let mut format_version: Option<u64> = None;
    let mut session_id: Option<String> = None;
    let mut chunk_groups: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
    let mut referenced_chunk_seqs = BTreeSet::new();
    let mut referenced_ranges = Vec::new();
    let mut group_referenced_messages = BTreeSet::new();
    loop {
        bytes.clear();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                // DSH appends zstd frames while the collector reads. A cut
                // final frame contributes only its fully decoded records and
                // stays a visible pending gap until the next scan.
                out.coverage.pending_files = 1;
                break;
            }
            Err(_) => return Err(Error("read_failed")),
        }
        if bytes.last() != Some(&b'\n') {
            out.coverage.pending_files = 1;
            break;
        }
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let v: Value = serde_json::from_slice(&bytes).map_err(|_| Error("invalid_jsonl"))?;
        let kind = v
            .get("type")
            .and_then(Value::as_str)
            .ok_or(Error("unsupported_record_shape"))?;
        if format_version.is_none() {
            if kind != "session" {
                return Err(Error("unsupported_record_shape"));
            }
            let version = v
                .get("version")
                .and_then(Value::as_u64)
                .ok_or(Error("unsupported_record_shape"))?;
            if version > 4 {
                return Err(Error("unsupported_session_version"));
            }
            format_version = Some(version);
            session_id = v
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned);
            continue;
        }
        let version = format_version.unwrap_or(4);
        match kind {
            "assistant/message" => {
                let data = v
                    .get("data")
                    .filter(|d| d.is_object())
                    .ok_or(Error("unsupported_record_shape"))?;
                let timestamp = v.get("time").and_then(Value::as_i64);
                let turn = data.get("turn").and_then(Value::as_i64);
                let step = data.get("step").and_then(Value::as_i64);
                if !add_source_refs(&v, &mut referenced_chunk_seqs, &mut referenced_ranges) {
                    if let (Some(turn), Some(step)) = (turn, step) {
                        group_referenced_messages.insert((turn, step));
                    }
                }
                let Some(usage_value) = data.get("usage").filter(|u| !u.is_null()) else {
                    if data.get("interrupted").and_then(Value::as_bool) == Some(true) {
                        out.coverage.failed_call_records += 1;
                    } else {
                        out.coverage.unclassified_usage_records += 1;
                    }
                    continue;
                };
                out.coverage.usage_records += 1;
                let Some(tokens) = usage(usage_value, &mut out.coverage, version < 4)? else {
                    out.coverage.unclassified_usage_records += 1;
                    continue;
                };
                let message = data.get("message").filter(|m| m.is_object());
                let mut raw_model = message.and_then(|m| string_field(m, &["source", "model"]));
                let mut raw_provider =
                    message.and_then(|m| string_field(m, &["source", "provider"]));
                let mut stable_id = message
                    .and_then(|m| string_field(m, &["id"]))
                    .map(str::to_owned);
                if message.is_none()
                    && version == 0
                    && data.get("content").is_some()
                    && data.get("provenance").is_some()
                {
                    raw_provider = string_field(data, &["provenance", "provider"]);
                    raw_model = string_field(data, &["provenance", "model"]);
                    if let (Some(id), Some(seq)) =
                        (session_id.as_deref(), v.get("seq").and_then(Value::as_i64))
                    {
                        stable_id = Some(format!("legacy-message:{id}:{seq}"));
                    }
                }
                let key = event_key(
                    "message",
                    stable_id.as_deref(),
                    timestamp,
                    turn,
                    step,
                    raw_provider,
                    raw_model,
                    &tokens,
                );
                let record = make_record(
                    key,
                    raw_model,
                    raw_provider,
                    tokens,
                    timestamp,
                    aliases,
                    &mut out.coverage,
                );
                insert_record(&mut seen, record)?;
            }
            "compaction/summary" => {
                let data = v
                    .get("data")
                    .filter(|d| d.is_object())
                    .ok_or(Error("unsupported_record_shape"))?;
                let Some(usage_value) = data.get("usage").filter(|u| !u.is_null()) else {
                    if data.get("llmStreamCall").and_then(Value::as_bool) == Some(true) {
                        out.coverage.unclassified_usage_records += 1;
                    }
                    continue;
                };
                out.coverage.usage_records += 1;
                let Some(tokens) = usage(usage_value, &mut out.coverage, version < 4)? else {
                    out.coverage.unclassified_usage_records += 1;
                    continue;
                };
                let raw_model = string_field(data, &["model"]);
                let raw_provider = string_field(data, &["provider"]);
                let stable_id = string_field(data, &["compactionId"]);
                let timestamp = v.get("time").and_then(Value::as_i64);
                let key = event_key(
                    "compaction",
                    stable_id,
                    timestamp,
                    None,
                    None,
                    raw_provider,
                    raw_model,
                    &tokens,
                );
                let record = make_record(
                    key,
                    raw_model,
                    raw_provider,
                    tokens,
                    timestamp,
                    aliases,
                    &mut out.coverage,
                );
                insert_record(&mut seen, record)?;
            }
            "assistant/chunk" => {
                let data = v.get("data").filter(|d| d.is_object());
                if let Some(data) = data {
                    if let (Some(turn), Some(step)) = (
                        data.get("turn").and_then(Value::as_i64),
                        data.get("step").and_then(Value::as_i64),
                    ) {
                        if let Some(seq) = v.get("seq").and_then(Value::as_i64) {
                            chunk_groups.insert(seq, (turn, step));
                        }
                    }
                }
            }
            "assistant/attempt" => {
                // A failed/retried/cancelled model attempt can be billed even
                // though it has no assistant/message usage record. Its cost is
                // unknown to this aggregate-only collector; expose the gap.
                out.coverage.failed_call_records += 1;
            }
            "session/title-llm-request" | "web/deepseek-search-llm-request" => {
                // DSH logs these model requests without a usage record.
                out.coverage.unclassified_usage_records += 1;
            }
            _ => {
                if has_usage_like_key(&v) {
                    return Err(Error("unsupported_usage_record"));
                }
            }
        }
    }
    let mut unfinished_groups = BTreeSet::new();
    for (seq, group) in chunk_groups {
        if !is_referenced(seq, &referenced_chunk_seqs, &referenced_ranges)
            && !group_referenced_messages.contains(&group)
        {
            unfinished_groups.insert(group);
        }
    }
    out.coverage.failed_call_records += unfinished_groups.len() as u64;
    out.records = seen.into_values().collect();
    Ok(out)
}
