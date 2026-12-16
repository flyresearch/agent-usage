//! agy field projection reviewed against the pinned MIT tokscale-core adapter.
//! Unlike the reference, errors are not empty results and date never uses mtime
//! or session creation as a substitute for a missing generation timestamp.
use super::{
    open_readonly,
    wire::{Message, Value},
};
use crate::{
    parser::{Parsed, Record},
    protocol::*,
};
use chrono::{DateTime, FixedOffset, Utc};
use rusqlite::TransactionBehavior;
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Time {
    Unique(i64),
    Ambiguous,
}
fn insert_time<K: Ord>(map: &mut BTreeMap<K, Time>, key: K, time: i64) {
    map.entry(key)
        .and_modify(|old| {
            if *old != Time::Unique(time) {
                *old = Time::Ambiguous;
            }
        })
        .or_insert(Time::Unique(time));
}
fn timestamp(message: Option<Message<'_>>) -> Result<Option<i64>> {
    let Some(m) = message else {
        return Ok(None);
    };
    let seconds = m.number(1)?.unwrap_or(0);
    let nanos = m.number(2)?.unwrap_or(0);
    if seconds == 0 || seconds > i64::MAX as u64 || nanos >= 1_000_000_000 {
        return Ok(None);
    }
    Ok(DateTime::<Utc>::from_timestamp(seconds as i64, nanos as u32).map(|t| t.timestamp_millis()))
}
fn token(m: &Message<'_>, n: u32) -> Result<u64> {
    let value = m.number(n)?.unwrap_or(0);
    if value > i64::MAX as u64 {
        return Err(Error("invalid_token_field"));
    }
    Ok(value)
}

pub fn parse_file(
    path: &Path,
    aliases: &BTreeMap<String, String>,
    file_key: &str,
) -> Result<(Parsed, u64)> {
    parse_file_with_policy(path, &ModelResolver::default_for(aliases), file_key)
}
pub fn parse_file_with_policy(
    path: &Path,
    aliases: &ModelResolver<'_>,
    file_key: &str,
) -> Result<(Parsed, u64)> {
    let mut connection = open_readonly(path)?;
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(|_| Error("sqlite_transaction_failed"))?;
    let has_steps: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='steps')",
            [],
            |r| r.get(0),
        )
        .map_err(|_| Error("sqlite_schema_failed"))?;
    let has_usage: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='gen_metadata')",
            [],
            |r| r.get(0),
        )
        .map_err(|_| Error("sqlite_schema_failed"))?;
    if !has_usage {
        return Err(Error("unsupported_sqlite_schema"));
    }
    let mut by_response = BTreeMap::new();
    let mut by_index = BTreeMap::new();
    let mut bytes_read = 0u64;
    if has_steps {
        let mut stmt = tx
            .prepare("SELECT metadata FROM steps WHERE step_type=15 AND metadata IS NOT NULL")
            .map_err(|_| Error("unsupported_sqlite_schema"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .map_err(|_| Error("sqlite_read_failed"))?;
        for row in rows {
            let blob = row.map_err(|_| Error("invalid_sqlite_field"))?;
            bytes_read += blob.len() as u64;
            let m = Message::parse(&blob)?;
            let Some(time) = timestamp(m.message(1)?)? else {
                continue;
            };
            if let Some(response) = m.message(9)? {
                if let Some(id) = response.bytes(11)?.filter(|b| !b.is_empty()) {
                    insert_time(&mut by_response, hash(id), time);
                }
            }
            if let Some(generation) = m.message(20)? {
                // proto3 omits a zero index: a present generation without #3
                // is generation 0 (verified against response-id joins).
                let index = generation.number(3)?.unwrap_or(0);
                insert_time(&mut by_index, index, time);
            }
        }
    }
    let mut out = Parsed::default();
    let mut records: BTreeMap<String, Record> = BTreeMap::new();
    {
        let mut stmt = tx
            .prepare("SELECT idx,data FROM gen_metadata ORDER BY idx")
            .map_err(|_| Error("unsupported_sqlite_schema"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))
            .map_err(|_| Error("sqlite_read_failed"))?;
        for row in rows {
            let (index, blob) = row.map_err(|_| Error("invalid_sqlite_field"))?;
            if index < 0 {
                return Err(Error("invalid_generation_index"));
            }
            bytes_read = bytes_read
                .checked_add(blob.len() as u64)
                .ok_or(Error("byte_count_overflow"))?;
            let root = Message::parse(&blob)?;
            let Some(chat) = root.message(1)? else {
                return Err(Error("unsupported_agy_schema"));
            };
            let Some(usage) = chat.message(4)? else {
                continue;
            };
            if usage.is_empty() {
                continue;
            }
            out.coverage.usage_records += 1;
            out.coverage.unsupported_fields += usage_metadata_gaps(&usage)
                + usage.unknown_fields(&[1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12]);
            let tokens = Tokens {
                input: token(&usage, 1)?
                    .checked_add(token(&usage, 2)?)
                    .ok_or(Error("token_overflow"))?,
                cache_read: token(&usage, 5)?,
                cache_write: 0,
                output: token(&usage, 9)?,
                reasoning: token(&usage, 10)?,
            };
            tokens.total()?;
            let output = tokens
                .output
                .checked_add(tokens.reasoning)
                .ok_or(Error("token_overflow"))?;
            if usage.number(3)?.is_some_and(|reported| reported != output) {
                return Err(Error("agy_output_total_mismatch"));
            }
            if output > 0 && usage.number(3)?.is_none() {
                return Err(Error("unsupported_agy_schema"));
            }
            let response = usage.string(11)?.filter(|s| !s.trim().is_empty());
            let raw_model = chat.string(19)?.filter(|s| !s.trim().is_empty());
            if response.is_none() && raw_model.is_none() {
                // Timing metadata alone cannot distinguish a completed response
                // from an interrupted request with a prefilled prompt.
                let completed = output > 0 || token(&usage, 2)? > 0;
                if !completed {
                    // A request started and superseded before any response: only
                    // the prefilled prompt counter exists, so usage is unknown.
                    let started_only = usage.field_numbers().all(|n| n == 1)
                        && usage.number(1)? == chat.number(3)?
                        && [11, 12].iter().all(|n| {
                            !chat.has(*n)
                                || matches!(chat.single(*n), Some(Value::Bytes(b)) if b.is_empty())
                        });
                    if started_only {
                        out.coverage.failed_call_records += 1;
                    } else {
                        out.coverage.unclassified_usage_records += 1;
                    }
                    continue;
                }
            }
            // A completed call without a model id keeps its tokens; its display
            // name (#21) resolves only through an explicit alias, else unknown.
            let raw_model = match raw_model {
                Some(id) => Some(id),
                None => chat
                    .string(21)?
                    .filter(|s| !s.trim().is_empty() && aliases.aliases.contains_key(*s)),
            };
            let native = if let Some(meta) = chat.message(9)? {
                timestamp(meta.message(4)?)?
            } else {
                None
            };
            let by_id = response
                .and_then(|r| by_response.get(&hash(r.as_bytes())))
                .copied();
            let by_idx = by_index.get(&(index as u64)).copied();
            let joined = match (by_id, by_idx) {
                (Some(Time::Ambiguous), _) | (_, Some(Time::Ambiguous)) => Some(Time::Ambiguous),
                (Some(Time::Unique(a)), Some(Time::Unique(b))) if a != b => Some(Time::Ambiguous),
                (a, b) => a.or(b),
            };
            let time = if let Some(t) = native {
                Some(t)
            } else {
                match joined {
                    Some(Time::Unique(t)) => Some(t),
                    Some(Time::Ambiguous) => {
                        out.coverage.ambiguous_time_records += 1;
                        None
                    }
                    None => None,
                }
            };
            let day = time
                .and_then(DateTime::<Utc>::from_timestamp_millis)
                .map(|t| {
                    t.with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap())
                        .format("%Y-%m-%d")
                        .to_string()
                });
            if day.is_none() {
                out.coverage.missing_time_records += 1;
            }
            let model = crate::parser::model(raw_model, aliases, &mut out.coverage);
            let key = if let Some(id) = response {
                hash(&serde_json::to_vec(&("agy-response", id)).unwrap())
            } else {
                out.coverage.missing_identity_records += 1;
                hash(&serde_json::to_vec(&("agy-generation", file_key, index)).unwrap())
            };
            let record = Record {
                messages: if response.is_some() {
                    MessageCount::one()
                } else {
                    MessageCount::default()
                },
                key: key.clone(),
                model,
                model_key: hash(raw_model.unwrap_or("").as_bytes()),
                message_key: None,
                codex_response_model: false,
                request_present: false,
                cache_write_uncertain: false,
                claude_usage_stage: 0,
                day,
                event_time: time.map(|v| v.div_euclid(1000)),
                hour: time.and_then(|t| crate::parser::event_hour(&serde_json::json!(t))),
                execution_role: None,
                tokens,
                interval: None,
                time_basis: None,
                usage_kind: None,
                backend: None,
                provider: None,
            };
            if let Some(old) = records.get_mut(&key) {
                if old.event_time != record.event_time {
                    old.event_time = None;
                }
                if old.tokens != record.tokens
                    || old.day != record.day
                    || old.hour != record.hour
                    || old.model_key != record.model_key
                {
                    return Err(Error("conflicting_response_replay"));
                }
            } else {
                records.insert(key, record);
            }
        }
    }
    tx.rollback()
        .map_err(|_| Error("sqlite_transaction_failed"))?;
    out.records = records.into_values().collect();
    Ok((out, bytes_read))
}

/// Usage fields #6 (provider enum), #7/#12 (response ids) and #8 (session label
/// pair) carry no tokens. Recognize only the observed shapes; anything else is
/// counted as unsupported rather than silently accepted.
fn utf8(v: Option<Value<'_>>) -> Option<&str> {
    match v {
        Some(Value::Bytes(b)) => std::str::from_utf8(b).ok(),
        _ => None,
    }
}
fn usage_metadata_gaps(usage: &Message<'_>) -> u64 {
    let ok = |n: u32| match n {
        6 => matches!(usage.single(6), Some(Value::Integer(_))),
        7 => utf8(usage.single(7)).is_some(),
        12 => utf8(usage.single(12)).is_some_and(|id| utf8(usage.single(11)) == Some(id)),
        8 => match usage.single(8) {
            Some(Value::Bytes(b)) => Message::parse(b).is_ok_and(|m| {
                m.field_numbers().eq([1, 2])
                    && utf8(m.single(1)).is_some()
                    && utf8(m.single(2)).is_some()
            }),
            _ => false,
        },
        _ => true,
    };
    [6, 7, 8, 12]
        .into_iter()
        .filter(|n| usage.has(*n) && !ok(*n))
        .map(|n| usage.count(n))
        .sum()
}
