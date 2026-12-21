use agent_usage::*;
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::Path};
use tempfile::TempDir;

fn aliases() -> BTreeMap<String, String> {
    [("fixture-model".into(), "display-model".into())].into()
}

fn complete_usage(input: u64, output: u64) -> Value {
    json!({"inputTokens": input, "outputTokens": output, "cacheReadTokens": 0, "cacheWriteTokens": 0})
}

fn header(id: &str) -> Value {
    json!({
        "type": "session",
        "version": 4,
        "id": id,
        "createdAt": 1767283200000i64,
        "cwd": "/synthetic/project",
        "isSeeded": false,
        "delegationDepth": 0,
        "agentPreset": "standard"
    })
}

#[allow(clippy::too_many_arguments)]
fn step(
    message_id: &str,
    seq: i64,
    time: i64,
    turn: i64,
    step: i64,
    provider: &str,
    model: &str,
    usage: Value,
) -> Value {
    let source = json!({"kind": "model", "provider": provider, "model": model});
    json!({
        "type": "assistant/message",
        "seq": seq,
        "time": time,
        "data": {
            "turn": turn,
            "step": step,
            "message": {
                "id": message_id,
                "role": "assistant",
                "content": [{"type": "text", "text": "PRIVATE-FIXTURE"}],
                "source": source
            },
            "usage": usage,
            "stream": []
        }
    })
}

fn summary(compaction_id: &str, time: i64, provider: &str, model: &str, usage: Value) -> Value {
    json!({
        "type": "compaction/summary",
        "seq": 99,
        "time": time,
        "data": {
            "compactionId": compaction_id,
            "provider": provider,
            "model": model,
            "usage": usage
        }
    })
}

fn jsonl(rows: &[Value]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in rows {
        out.extend_from_slice(row.to_string().as_bytes());
        out.push(b'\n');
    }
    out
}

fn parse(rows: &[Value]) -> Result<parser::Parsed> {
    parser::parse(
        jsonl(rows).as_slice(),
        "dsh-jsonl",
        &aliases(),
        "fixture-file",
    )
}

fn config(root: &Path) -> Config {
    Config {
        model_fallbacks: Default::default(),
        schema_version: 1,
        host_id: "dsh-fixture-host".into(),
        sources: vec![Source {
            id: "dsh-main".into(),
            adapter: "dsh-jsonl".into(),
            paths: vec![root.to_owned()],
        }],
        model_aliases: aliases(),
        model_name_policy: None,
    }
}

fn write_zstd(path: &Path, rows: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, zstd::encode_all(jsonl(rows).as_slice(), 3).unwrap()).unwrap();
}

#[test]
fn maps_disjoint_usage_hours_and_provider_label() {
    let first = step(
        "message-one",
        17,
        1767283200000,
        1,
        1,
        "deepseek-official",
        "fixture-model",
        json!({
            "inputTokens": 100,
            "outputTokens": 20,
            "cacheReadTokens": 30,
            "cacheWriteTokens": 4,
            "reasoningTokens": 5,
            "totalTokens": 154
        }),
    );
    let second = step(
        "message-two",
        30,
        1767320000000,
        1,
        2,
        "other-provider",
        "other-model",
        complete_usage(7, 3),
    );
    let parsed = parse(&[header("session-a"), first, second]).unwrap();
    assert_eq!(parsed.records.len(), 2);
    assert_eq!(parsed.coverage.usage_records, 2);
    assert_eq!(parsed.coverage.unsupported_fields, 0);
    assert_eq!(parsed.coverage.unknown_model_records, 0);

    let first = parsed
        .records
        .iter()
        .find(|record| record.model == "display-model")
        .unwrap();
    assert_eq!(
        first.tokens,
        Tokens {
            input: 100,
            cache_read: 30,
            cache_write: 4,
            output: 15,
            reasoning: 5
        }
    );
    assert_eq!(first.messages, MessageCount::one());
    assert_eq!(first.day.as_deref(), Some("2026-01-02"));
    assert_eq!(first.hour, Some(0));
    assert_eq!(first.event_time, Some(1767283200));
    assert!(first.provider.as_ref().unwrap().starts_with("provider-"));
    assert!(!first.provider.as_ref().unwrap().contains("deepseek"));

    let second = parsed
        .records
        .iter()
        .find(|record| record.model == "other-model")
        .unwrap();
    assert_eq!(
        second.tokens,
        Tokens {
            input: 7,
            output: 3,
            ..Tokens::default()
        }
    );
    assert_eq!(second.hour, Some(10));
    assert_ne!(first.provider, second.provider);
}

#[test]
fn stable_message_ids_deduplicate_seeded_fork_copies() {
    let t = TempDir::new().unwrap();
    let root = t.path();
    let project = root.join("--synthetic-project--");
    let parent = project.join("session-parent");
    let child = project.join("session-child");
    let message_one = step(
        "message-one",
        1,
        1767283200000,
        1,
        1,
        "deepseek-official",
        "fixture-model",
        complete_usage(100, 20),
    );
    let message_two = step(
        "message-two",
        2,
        1767283201000,
        1,
        2,
        "deepseek-official",
        "fixture-model",
        complete_usage(200, 30),
    );
    let message_three = step(
        "message-three",
        20,
        1767283202000,
        2,
        1,
        "deepseek-official",
        "fixture-model",
        complete_usage(300, 40),
    );

    write_zstd(
        &parent.join("session.v4.jsonl.zstd"),
        &[header("session-parent"), message_one.clone(), message_two],
    );
    // A seeded fork copies its parent's event verbatim, including message id.
    let mut child_header = header("session-child");
    child_header["isSeeded"] = json!(true);
    child_header["parentSession"] = json!("session-parent");
    write_zstd(
        &child.join("session.v4.jsonl.zstd"),
        &[child_header, message_one, message_three],
    );
    // A non-session JSONL file in a DSH root is not a source.
    fs::write(root.join("unrelated.jsonl"), b"{not valid json}\n").unwrap();

    let state = TempDir::new().unwrap();
    let cache = state.path().join("cache.json");
    let snapshot = collect(&config(root), Some(&cache)).unwrap();
    assert_eq!(
        snapshot.totals.total().unwrap(),
        100 + 20 + 200 + 30 + 300 + 40
    );
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.rows[0].agent, "dsh");
    assert_eq!(snapshot.rows[0].model, "display-model");
    assert_eq!(
        snapshot.rows[0].messages,
        MessageCount::one()
            .checked_add(MessageCount::one())
            .unwrap()
            .checked_add(MessageCount::one())
            .unwrap()
    );
    assert_eq!(snapshot.sources[0].files, 2);
    assert!(snapshot.coverage_complete);
    assert_eq!(
        output::summary(&snapshot).unwrap()["known_total_tokens"],
        690
    );
    let warm = collect(&config(root), Some(&cache)).unwrap();
    assert_eq!(warm.totals, snapshot.totals);
    assert_eq!(warm.sources[0].cache_hits, 2);
    assert!(warm.coverage_complete);
}

#[test]
fn compaction_counts_once_and_gaps_stay_visible() {
    let compaction = summary(
        "compaction-one",
        1767283500000,
        "deepseek-official",
        "fixture-model",
        json!({
            "inputTokens": 171220,
            "outputTokens": 5270,
            "cacheReadTokens": 100,
            "cacheWriteTokens": 5,
            "reasoningTokens": 270,
            "totalTokens": 171220 + 5270 + 100 + 5
        }),
    );
    let mut again = compaction.clone();
    again["seq"] = json!(100);
    let parsed = parse(&[
        header("session-a"),
        compaction,
        again,
        json!({"type": "assistant/attempt", "seq": 101, "time": 1767283600000i64,
        "data": {"turn": 1, "step": 3, "stream": [
            {"type": "chunk", "time": 1767283600000i64,
             "chunk": {"type": "usage", "usage": {"inputTokens": 900, "outputTokens": 9}}}
        ]}}),
        json!({"type": "session/title-llm-request", "seq": 102, "time": 1767283601000i64,
               "data": {"route": {"provider": "deepseek-official", "model": "fixture-model"}}}),
        json!({"type": "web/deepseek-search-llm-request", "seq": 103, "time": 1767283602000i64,
               "data": {"body": {"model": "fixture-model"}}}),
        json!({
            "type": "assistant/message",
            "seq": 104,
            "time": 1767283603000i64,
            "data": {"turn": 1, "step": 4, "text": "no usage", "interrupted": true}
        }),
        json!({
            "type": "assistant/message",
            "seq": 105,
            "time": 1767283604000i64,
            "data": {"turn": 1, "step": 5, "text": "no usage"}
        }),
        json!({
            "type": "compaction/summary",
            "seq": 106,
            "time": 1767283605000i64,
            "data": {"compactionId": "compaction-no-usage", "llmStreamCall": true}
        }),
    ])
    .unwrap();
    assert_eq!(parsed.records.len(), 1);
    // Duplicate compaction events count as one metered response; raw usage
    // observations remain diagnostic.
    assert_eq!(parsed.records[0].messages, MessageCount::one());
    assert_eq!(parsed.records[0].model, "display-model");
    assert_eq!(
        parsed.records[0].tokens,
        Tokens {
            input: 171220,
            cache_read: 100,
            cache_write: 5,
            output: 5000,
            reasoning: 270
        }
    );
    assert_eq!(parsed.coverage.usage_records, 2);
    assert_eq!(parsed.coverage.failed_call_records, 2);
    assert_eq!(parsed.coverage.unclassified_usage_records, 4);
}

#[test]
fn invalid_usage_and_conflicting_replays_fail_explicitly() {
    let base_usage = json!({"inputTokens": 100, "outputTokens": 20, "cacheReadTokens": 30,
                           "cacheWriteTokens": 4, "reasoningTokens": 5, "totalTokens": 154});
    for (pointer, value, error) in [
        ("/inputTokens", json!(-1), "invalid_token_field"),
        ("/outputTokens", json!(1.5), "invalid_token_field"),
        ("/reasoningTokens", json!(21), "invalid_reasoning_subset"),
        ("/totalTokens", json!(153), "invalid_reported_total"),
    ] {
        let mut usage = base_usage.clone();
        *usage.pointer_mut(pointer).unwrap() = value;
        let row = step(
            "message-bad",
            2,
            1767283200000,
            1,
            1,
            "p",
            "fixture-model",
            usage,
        );
        assert_eq!(
            parse(&[header("session-a"), row]).unwrap_err().0,
            error,
            "{pointer}"
        );
    }
    let mut bad = step(
        "message-bad",
        2,
        1767283200000,
        1,
        1,
        "p",
        "fixture-model",
        base_usage.clone(),
    );
    bad["data"]["usage"]
        .as_object_mut()
        .unwrap()
        .remove("inputTokens");
    assert_eq!(
        parse(&[header("session-a"), bad]).unwrap_err().0,
        "missing_token_field"
    );

    let first = step(
        "message-same",
        2,
        1767283200000,
        1,
        1,
        "p",
        "fixture-model",
        base_usage,
    );
    let mut changed = first.clone();
    changed["data"]["usage"]["outputTokens"] = json!(21);
    changed["data"]["usage"]["totalTokens"] = json!(155);
    assert_eq!(
        parse(&[header("session-a"), first.clone(), changed])
            .unwrap_err()
            .0,
        "conflicting_replay"
    );
    let mut changed_model = first.clone();
    changed_model["data"]["message"]["source"]["model"] = json!("other-model");
    assert_eq!(
        parse(&[header("session-a"), first.clone(), changed_model])
            .unwrap_err()
            .0,
        "conflicting_replay"
    );
    let mut changed_provider = first.clone();
    changed_provider["data"]["message"]["source"]["provider"] = json!("other-provider");
    assert_eq!(
        parse(&[header("session-a"), first.clone(), changed_provider])
            .unwrap_err()
            .0,
        "conflicting_replay"
    );
    let mut changed_hour = first.clone();
    changed_hour["time"] = json!(1767286800000i64);
    assert_eq!(
        parse(&[header("session-a"), first.clone(), changed_hour])
            .unwrap_err()
            .0,
        "conflicting_replay"
    );
    let mut changed_day = first.clone();
    changed_day["time"] = json!(1767369600000i64);
    assert_eq!(
        parse(&[header("session-a"), first, changed_day])
            .unwrap_err()
            .0,
        "conflicting_replay"
    );
    let unknown_usage = json!({
        "type": "future/model-call",
        "seq": 3,
        "time": 1767283200000i64,
        "data": {"nested": {"usage": {"inputTokens": 1, "outputTokens": 1}}}
    });
    assert_eq!(
        parse(&[header("session-a"), unknown_usage]).unwrap_err().0,
        "unsupported_usage_record"
    );
    let config_only = json!({
        "type": "request/header",
        "seq": 4,
        "time": 1767283200000i64,
        "data": {"header": {"config": {"maxTokens": 4096}}}
    });
    let parsed = parse(&[header("session-a"), config_only]).unwrap();
    assert!(parsed.records.is_empty());
    assert_eq!(parsed.coverage.unclassified_usage_records, 0);
}

#[test]
fn truncated_final_zstd_frame_is_pending_until_repaired() {
    let t = TempDir::new().unwrap();
    let root = t.path();
    let path = root
        .join("--project--")
        .join("session-cut")
        .join("session.v4.jsonl.zstd");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let rows = [
        header("session-cut"),
        step(
            "message-one",
            1,
            1767283200000,
            1,
            1,
            "p",
            "fixture-model",
            complete_usage(100, 20),
        ),
        step(
            "message-two",
            2,
            1767283201000,
            1,
            2,
            "p",
            "fixture-model",
            complete_usage(200, 30),
        ),
    ];
    let mut bytes = Vec::new();
    for row in &rows {
        bytes.extend(zstd::encode_all(format!("{row}\n").as_bytes(), 3).unwrap());
    }
    let complete = bytes.clone();
    bytes.truncate(bytes.len() - 4);
    fs::write(&path, bytes).unwrap();

    let cfg = config(root);
    let partial = collect(&cfg, None).unwrap();
    assert!(partial.complete);
    assert!(!partial.coverage_complete);
    assert_eq!(partial.sources[0].coverage.pending_files, 1);
    assert_eq!(partial.totals.total().unwrap(), 120);

    fs::write(&path, complete).unwrap();
    let repaired = collect(&cfg, None).unwrap();
    assert!(repaired.coverage_complete);
    assert_eq!(repaired.sources[0].coverage.pending_files, 0);
    assert_eq!(repaired.totals.total().unwrap(), 350);
}

#[test]
fn recent_activity_buckets_and_summary_accept_dsh() {
    let t = TempDir::new().unwrap();
    let root = t.path();
    let now = chrono::Utc::now().timestamp_millis() - 5_000;
    let path = root
        .join("--project--")
        .join("session-recent")
        .join("session.v4.jsonl.zstd");
    write_zstd(
        &path,
        &[
            header("session-recent"),
            step(
                "message-recent",
                1,
                now,
                1,
                1,
                "deepseek-official",
                "fixture-model",
                complete_usage(10, 5),
            ),
        ],
    );
    let snapshot = collect(&config(root), None).unwrap();
    assert!(snapshot.coverage_complete);
    let recent = snapshot.recent_activity.as_ref().unwrap();
    assert!(recent
        .buckets
        .iter()
        .any(|b| b.agent == "dsh" && b.tokens == 15));
    output::summary(&snapshot).unwrap();
}

#[test]
fn missing_message_id_fallback_is_sequence_insensitive() {
    let first = step(
        "",
        1,
        1767283200000,
        1,
        1,
        "deepseek-official",
        "fixture-model",
        complete_usage(100, 20),
    );
    let mut second = first.clone();
    second["seq"] = json!(99);
    let parsed = parse(&[header("session-a"), first, second]).unwrap();
    assert_eq!(parsed.records.len(), 1);
    assert_eq!(parsed.records[0].messages, MessageCount::one());
    assert_eq!(parsed.coverage.usage_records, 2);
}

fn legacy_usage(input: u64, output: u64, cache_read: u64, reasoning: u64) -> Value {
    json!({"inputTokens": input, "outputTokens": output,
           "cacheReadTokens": cache_read, "reasoningTokens": reasoning})
}

#[test]
fn legacy_generations_use_optional_cache_semantics() {
    for version in 0..=3u64 {
        let mut old_header = header("session-old");
        old_header["version"] = json!(version);
        let row = step(
            "message-old",
            5,
            1767283200000,
            1,
            1,
            "p",
            "fixture-model",
            legacy_usage(100, 20, 30, 5),
        );
        let parsed = parse(&[old_header, row]).unwrap();
        assert_eq!(parsed.records.len(), 1, "version {version}");
        assert_eq!(
            parsed.records[0].tokens,
            Tokens {
                input: 100,
                cache_read: 30,
                output: 15,
                reasoning: 5,
                cache_write: 0
            },
            "version {version}"
        );
        assert_eq!(parsed.coverage.usage_records, 1);
        assert_eq!(parsed.coverage.unclassified_usage_records, 0);
    }
    let mut future = header("session-future");
    future["version"] = json!(5);
    assert_eq!(
        parse(&[future]).unwrap_err().0,
        "unsupported_session_version"
    );
}

#[test]
fn legacy_chunk_groups_without_message_are_failed_calls() {
    let mut old_header = header("session-old");
    old_header["version"] = json!(0);
    let orphan = json!({
        "type": "assistant/chunk",
        "seq": 10,
        "time": 1767283200000i64,
        "data": {"turn": 1, "step": 1,
                 "chunk": {"type": "usage", "usage": {"inputTokens": 90, "outputTokens": 9}}}
    });
    let parsed = parse(&[old_header.clone(), orphan.clone()]).unwrap();
    assert!(parsed.records.is_empty());
    assert_eq!(parsed.coverage.failed_call_records, 1);
    assert_eq!(parsed.coverage.unclassified_usage_records, 0);

    let mut completed = step(
        "message-old",
        11,
        1767283201000,
        1,
        1,
        "p",
        "fixture-model",
        legacy_usage(100, 20, 30, 5),
    );
    completed["sourceEventSeqs"] = json!([10]);
    let parsed = parse(&[old_header, orphan, completed]).unwrap();
    assert_eq!(parsed.records.len(), 1);
    assert_eq!(parsed.coverage.failed_call_records, 0);
    assert_eq!(parsed.coverage.unclassified_usage_records, 0);
}

#[test]
fn legacy_v0_provenance_matches_migrated_message_identity() {
    let mut old_header = header("session-legacy");
    old_header["version"] = json!(0);
    let legacy = json!({
        "type": "assistant/message",
        "seq": 42,
        "time": 1767283200000i64,
        "data": {
            "turn": 1, "step": 1,
            "content": [{"type": "text", "text": "PRIVATE-FIXTURE"}],
            "provenance": {"kind": "model", "provider": "p", "model": "fixture-model"},
            "usage": {"inputTokens": 100, "outputTokens": 20,
                      "cacheReadTokens": 30, "reasoningTokens": 5}
        }
    });
    let legacy_parsed = parse(&[old_header, legacy]).unwrap();
    assert_eq!(legacy_parsed.records.len(), 1);
    assert_eq!(legacy_parsed.records[0].model, "display-model");

    let migrated = step(
        "legacy-message:session-legacy:42",
        7,
        1767283200000,
        1,
        1,
        "p",
        "fixture-model",
        json!({"inputTokens": 100, "outputTokens": 20, "cacheReadTokens": 30,
               "cacheWriteTokens": 0, "reasoningTokens": 5}),
    );
    let migrated_parsed = parse(&[header("session-v4"), migrated]).unwrap();
    assert_eq!(migrated_parsed.records.len(), 1);
    assert_eq!(legacy_parsed.records[0].key, migrated_parsed.records[0].key);
    assert_eq!(
        legacy_parsed.records[0].tokens,
        migrated_parsed.records[0].tokens
    );
}

#[test]
fn unprovable_cache_breakdown_is_unclassified_not_guessed() {
    let implicit_zero = step(
        "message-zero-cache",
        2,
        1767283200000,
        1,
        1,
        "p",
        "fixture-model",
        json!({"inputTokens": 100, "outputTokens": 20, "totalTokens": 120}),
    );
    let unproved_split = step(
        "message-unknown-cache",
        3,
        1767283201000,
        1,
        2,
        "p",
        "fixture-model",
        json!({"inputTokens": 100, "outputTokens": 20, "totalTokens": 130}),
    );
    let no_total_no_cache = step(
        "message-no-total",
        4,
        1767283202000,
        1,
        3,
        "p",
        "fixture-model",
        json!({"inputTokens": 100, "outputTokens": 20}),
    );
    let parsed = parse(&[
        header("session-a"),
        implicit_zero,
        unproved_split,
        no_total_no_cache,
    ])
    .unwrap();
    assert_eq!(parsed.records.len(), 1);
    assert_eq!(parsed.records[0].model, "display-model");
    assert_eq!(parsed.coverage.unclassified_usage_records, 2);
}

#[test]
fn missing_time_and_zero_token_metered_message_stay_visible() {
    let mut without_time = step(
        "message-no-time",
        2,
        1767283200000,
        1,
        1,
        "p",
        "fixture-model",
        complete_usage(10, 5),
    );
    without_time.as_object_mut().unwrap().remove("time");
    let parsed = parse(&[header("session-a"), without_time]).unwrap();
    assert_eq!(parsed.records.len(), 1);
    assert_eq!(parsed.records[0].day, None);
    assert_eq!(parsed.records[0].hour, None);
    assert_eq!(parsed.records[0].event_time, None);
    assert_eq!(parsed.records[0].tokens.total().unwrap(), 15);
    assert_eq!(parsed.coverage.missing_time_records, 1);

    let zero = step(
        "message-zero",
        3,
        1767283200000,
        1,
        2,
        "p",
        "fixture-model",
        complete_usage(0, 0),
    );
    let parsed = parse(&[header("session-a"), zero]).unwrap();
    assert_eq!(parsed.records.len(), 1);
    assert_eq!(parsed.records[0].messages, MessageCount::one());
    assert_eq!(parsed.records[0].tokens, Tokens::default());
}
