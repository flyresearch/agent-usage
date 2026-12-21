use agent_usage::*;
use serde_json::json;
use std::{fs, path::Path};

fn config(root: &Path, adapter: &str) -> Config {
    Config {
        model_fallbacks: Default::default(),
        schema_version: 1,
        host_id: "fixture".into(),
        sources: vec![Source {
            id: "source".into(),
            adapter: adapter.into(),
            paths: vec![root.into()],
        }],
        model_aliases: Default::default(),
        model_name_policy: None,
    }
}
#[test]
fn opencode_migration_wal_and_conflicts() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".local/share/opencode");
    let legacy = root.join("storage/message");
    fs::create_dir_all(&legacy).unwrap();
    let db = rusqlite::Connection::open(root.join("opencode.db")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE message(id TEXT,data TEXT);CREATE TABLE session_message(id TEXT,type TEXT,data TEXT);").unwrap();
    let mut m = json!({"id":"private-message","role":"assistant","modelID":"fixture","time":{"created":1767283200000i64},"tokens":{"input":10,"output":5,"reasoning":3,"cache":{"read":7,"write":2}}});
    fs::write(legacy.join("a.json"), m.to_string()).unwrap();
    db.execute("INSERT INTO message VALUES('a',?1)", [m.to_string()])
        .unwrap();
    m.as_object_mut().unwrap().remove("role");
    m.as_object_mut().unwrap().remove("modelID");
    m["model"] = json!({"id":"fixture"});
    m["id"] = json!("private-second");
    db.execute(
        "INSERT INTO session_message VALUES('b','assistant',?1)",
        [m.to_string()],
    )
    .unwrap();
    let mut c = config(&legacy, "opencode-json");
    c.sources = discover::discover_in_home(home.path(), false)
        .unwrap()
        .sources;
    assert_eq!(c.sources.len(), 2);
    let cache = home.path().join("cache");
    for _ in 0..2 {
        let s = collect(&c, Some(&cache)).unwrap();
        assert_eq!(s.totals.array(), [20, 14, 4, 10, 6]);
        assert!(s.coverage_complete);
        assert!(s.rows.iter().all(|r| r.agent == "opencode"));
        fleet::validate_snapshot(&s).unwrap();
        assert!(!fs::read_to_string(&cache).unwrap().contains("private-"));
    }
    db.execute("INSERT INTO message VALUES('c','{')", [])
        .unwrap();
    assert_eq!(
        collect(&c, Some(&cache)).unwrap_err().0,
        "invalid_sqlite_json"
    );
    db.execute("DELETE FROM message WHERE id='c'", []).unwrap();
    m["role"] = json!("assistant");
    m["id"] = json!("private-message");
    m["tokens"]["input"] = json!(11);
    fs::write(legacy.join("a.json"), m.to_string()).unwrap();
    assert_eq!(collect(&c, None).unwrap_err().0, "conflicting_replay");
}

fn scan(adapter: &str, name: &str, entries: &[serde_json::Value]) -> Result<Snapshot> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let content = entries.iter().map(|v| format!("{v}\n")).collect::<String>();
    fs::write(&path, content).unwrap();
    let c = config(dir.path(), adapter);
    let s = collect(&c, None)?;
    fleet::validate_snapshot(&s)?;
    assert_eq!(s.sources[0].files, 1);
    Ok(s)
}
#[test]
fn pi_replay_and_failed_call() {
    let msg = json!({"type":"message","id":"a","timestamp":"2026-01-01T16:03:05Z","message":{"role":"assistant","model":"m","usage":{"input":2,"output":3,"cacheRead":4,"cacheWrite":6,"totalTokens":15}}});
    let s = scan(
        "pi-jsonl",
        "a.jsonl",
        &[
            msg.clone(),
            msg,
            json!({"type":"message","message":{"role":"assistant","stopReason":"error"}}),
        ],
    )
    .unwrap();
    assert_eq!(s.totals.array(), [2, 4, 6, 3, 0]);
    assert_eq!(s.rows[0].hour, Some(0));
    assert_eq!(s.sources[0].coverage.failed_call_records, 1);
    assert!(!s.coverage_complete);
}

#[test]
fn kimi_wire_protocols_and_mirror() {
    let old = json!({"timestamp":1767283200.5,"message":{"type":"StatusUpdate","payload":{"message_id":"a","token_usage":{"input_other":2,"output":3,"input_cache_read":4,"input_cache_creation":5}}}});
    let modern = json!({"type":"usage.record","usageScope":"turn","model":"model","turnId":"turn","time":1767283200500i64,"usage":{"inputOther":2,"inputCacheRead":4,"inputCacheCreation":5,"output":3}});
    let mut mirror = modern.clone();
    mirror["type"] = json!("step.end");
    let s = scan("kimi-jsonl", "wire.jsonl", &[old, modern, mirror]).unwrap();
    assert_eq!(s.totals.array(), [4, 8, 10, 6, 0]);
    assert_eq!(s.sources[0].coverage.unknown_model_records, 1);
    assert_eq!(s.rows[0].hour, s.rows[1].hour);
}

#[test]
fn qwen_prompt_and_thoughts() {
    let mut q = json!({"type":"assistant","sessionId":"s","timestamp":"2026-01-01T00:00:00Z","model":"fixture","usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":4,"cachedContentTokenCount":3,"thoughtsTokenCount":2,"totalTokenCount":16}});
    let s = scan("qwen-jsonl", "p/chats/q.jsonl", &[q.clone()]).unwrap();
    assert_eq!(s.totals.array(), [7, 3, 0, 4, 2]);
    assert!(s.coverage_complete);
    q["usageMetadata"]["cachedContentTokenCount"] = json!(11);
    assert!(scan("qwen-jsonl", "p/chats/q.jsonl", &[q]).is_err());
}
#[test]
fn grok_model_breakdown_and_context() {
    let usage = json!({"inputTokens":12,"outputTokens":6,"cachedReadTokens":5,"reasoningTokens":2,"totalTokens":18,"modelCalls":3});
    let mut parent = usage.clone();
    parent["modelUsage"] = json!({"fixture":usage});
    let mut event = json!({"params":{"sessionId":"s","update":{"sessionUpdate":"turn_completed","usage":parent},"_meta":{"eventId":"x","agentTimestampMs":1767283200000i64}}});
    let context = json!({"params":{"_meta":{"totalTokens":999}}});
    let s = scan(
        "grok-jsonl",
        "updates.jsonl",
        &[context.clone(), event.clone()],
    )
    .unwrap();
    assert_eq!(s.totals.array(), [7, 5, 0, 4, 2]);
    assert_eq!(s.rows[0].messages.known, 3);
    assert!(
        !scan("grok-jsonl", "updates.jsonl", &[context])
            .unwrap()
            .coverage_complete
    );
    event["params"]["update"]["usage"]["modelUsage"]["fixture"]["reasoningTokens"] = json!(1);
    assert!(scan("grok-jsonl", "updates.jsonl", &[event]).is_err());
}
#[test]
fn gemini_legacy_and_stream() {
    let mut m = json!({"id":"m","type":"gemini","timestamp":"2026-01-01T00:00:00Z","model":"fixture","tokens":{"input":10,"output":3,"cached":2,"tool":2,"thoughts":4,"total":19}});
    let s = scan(
        "gemini-chats",
        "p/chats/session.json",
        &[json!({"sessionId":"s","messages":[m]})],
    )
    .unwrap();
    assert_eq!(s.totals.array(), [10, 2, 0, 3, 4]);
    m["tokens"]["total"] = json!(21);
    let s = scan(
        "gemini-chats",
        "p/chats/session.jsonl",
        &[json!({"sessionId":"s"}), m.clone(), m],
    )
    .unwrap();
    assert_eq!(s.totals.array(), [12, 2, 0, 3, 4]);
}

#[test]
fn cursor_exports_preserve_distinct_rows_and_reject_overlap() {
    let row = json!({"timestamp":"1767283200000","model":"fixture","tokenUsage":{"inputTokens":"7","outputTokens":4,"cacheReadTokens":2,"cacheWriteTokens":1}});
    let s = scan(
        "cursor-export",
        "usage.json",
        &[json!({"partial":true,"usageEventsDisplay":[row,row]})],
    )
    .unwrap();
    assert_eq!(s.totals.array(), [14, 4, 2, 8, 0]);
    assert!(!s.coverage_complete);
    let dir = tempfile::tempdir().unwrap();
    let c = config(dir.path(), "cursor-export");
    let csv="Date,Kind,Model,Input (w/ Cache Write),Input (w/o Cache Write),Cache Read,Output Tokens,Total Tokens\n2026-01-01T00:00:00Z,\"a,b\",fixture,1,7,2,4,14\n";
    fs::write(dir.path().join("a.csv"), csv).unwrap();
    assert_eq!(collect(&c, None).unwrap().totals.array(), [7, 2, 1, 4, 0]);
    fs::write(dir.path().join("b.csv"), csv).unwrap();
    assert_eq!(collect(&c, None).unwrap_err().0, "overlapping_exports");
}

#[test]
fn copilot_chat_only() {
    let mut span = json!({"type":"span","traceId":"trace","spanId":"span","endTime":[1767283200,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.response.model":"fixture","gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":6,"gen_ai.usage.cache_read.input_tokens":2,"gen_ai.usage.cache_write.input_tokens":1,"gen_ai.usage.reasoning.output_tokens":2}});
    let mut parent = span.clone();
    parent["attributes"]["gen_ai.operation.name"] = json!("invoke_agent");
    let s = scan(
        "copilot-otel",
        "trace.jsonl",
        &[span.clone(), parent, span.clone()],
    )
    .unwrap();
    assert_eq!(s.totals.array(), [7, 2, 1, 4, 2]);
    span["attributes"]["gen_ai.usage.reasoning.output_tokens"] = json!(7);
    assert!(scan("copilot-otel", "trace.jsonl", &[span]).is_err());
}

#[test]
fn ide_uses_matching_session_and_response_identity() {
    let header = json!({"type":"session_meta","sessionId":"s","modelId":"fixture"});
    let row = json!({"type":"usage","responseId":"r","sessionId":"s","input":3,"output":2,"reasoning":1,"timestamp":1767283200000i64});
    let s = scan(
        "antigravity-jsonl",
        "export.jsonl",
        &[header, row.clone(), row],
    )
    .unwrap();
    assert_eq!(s.rows[0].model, "fixture");
    assert_eq!(s.totals.array(), [3, 0, 0, 2, 1]);
}
#[test]
fn harness_discovery_filters_and_pending_tail() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        ".pi/agent/sessions",
        ".kimi/sessions",
        ".kimi-code/sessions",
        ".grok/sessions",
        ".qwen/projects",
        ".gemini/tmp",
        ".config/tokscale/antigravity-cache/sessions",
    ] {
        fs::create_dir_all(dir.path().join(name)).unwrap();
    }
    let mut c = config(dir.path(), "pi-jsonl");
    c.sources = discover::discover_in_home(dir.path(), false)
        .unwrap()
        .sources;
    assert_eq!(c.sources.len(), 6);
    fs::write(dir.path().join(".kimi/sessions/context.jsonl"), "unrelated").unwrap();
    fs::write(dir.path().join(".pi/agent/sessions/partial.jsonl"), "{").unwrap();
    let s = collect(&c, None).unwrap();
    assert!(!s.coverage_complete);
    assert_eq!(s.sources.iter().map(|s| s.files).sum::<u64>(), 1);
    assert_eq!(
        s.sources
            .iter()
            .map(|s| s.coverage.pending_files)
            .sum::<u64>(),
        1
    );
}

fn repeated_scan(adapter: &str, files: &[(&str, Vec<serde_json::Value>)]) -> Result<Snapshot> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("logs");
    for (name, rows) in files {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            file,
            rows.iter().map(|v| format!("{v}\n")).collect::<String>(),
        )
        .unwrap();
    }
    let c = config(&root, adapter);
    let cache = dir.path().join("cache");
    let first = collect(&c, Some(&cache))?;
    let warm = collect(&c, Some(&cache))?;
    assert_eq!(warm.sources[0].cache_hits, files.len() as u64);
    assert_eq!(warm.coverage_complete, first.coverage_complete);
    assert_eq!(json!(warm.rows), json!(first.rows));
    assert_eq!(warm.totals, first.totals);
    assert!(!fs::read_to_string(cache).unwrap().contains("private-"));
    fleet::validate_snapshot(&warm)?;
    Ok(warm)
}

#[test]
fn opencode_migration_and_fork_preserve_independent_messages() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("opencode-next.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE message(id TEXT,session_id TEXT,data TEXT); CREATE TABLE session_message(id TEXT,session_id TEXT,type TEXT,data TEXT);").unwrap();
    let c = config(&path, "opencode-sqlite");
    let mut m = json!({"role":"assistant","modelID":"m","providerID":"p","time":{"created":1767283200000i64,"completed":1767283200100i64},"tokens":{"input":8,"output":2,"cache":{"read":0,"write":0}}});
    db.execute("INSERT INTO message VALUES('old','s',?1)", [m.to_string()])
        .unwrap();
    for key in ["role", "modelID", "providerID"] {
        m.as_object_mut().unwrap().remove(key);
    }
    m["model"] = json!({"id":"m","providerID":"p"});
    let insert = |id: &str, s: &str, m: &serde_json::Value| {
        db.execute(
            "INSERT INTO session_message VALUES(?1,?2,'assistant',?3)",
            rusqlite::params![id, s, m.to_string()],
        )
        .unwrap();
    };
    insert("new", "s", &m);
    assert_eq!(collect(&c, None).unwrap().totals.total().unwrap(), 10);
    insert("fork", "branch", &m);
    assert_eq!(collect(&c, None).unwrap().totals.total().unwrap(), 10);
    db.execute("DELETE FROM message", []).unwrap();
    assert_eq!(collect(&c, None).unwrap().totals.total().unwrap(), 10);
    insert("distinct", "s", &m);
    assert_eq!(collect(&c, None).unwrap().totals.total().unwrap(), 20);
    db.execute("DELETE FROM session_message", []).unwrap();
    for id in ["x", "y"] {
        m["id"] = json!(id);
        insert(id, id, &m);
    }
    assert_eq!(collect(&c, None).unwrap().totals.total().unwrap(), 20);
}

fn turn(prompt: Option<&str>, event: Option<&str>) -> serde_json::Value {
    json!({"params":{"sessionId":"private-session","_meta":{"eventId":event,"agentTimestampMs":1767283200000i64},"update":{"sessionUpdate":"turn_completed","prompt_id":prompt,"_meta":{"modelId":"m"},"usage":{"inputTokens":8,"outputTokens":2,"modelCalls":2}}}})
}

#[test]
fn grok_replay_by_prompt_and_linked_event_across_files() {
    let s = repeated_scan(
        "grok-jsonl",
        &[
            (
                "a/updates.jsonl",
                vec![turn(None, Some("private-a")), turn(Some("private-p"), None)],
            ),
            (
                "b/updates.jsonl",
                vec![
                    turn(Some("private-p"), Some("private-a")),
                    turn(Some("private-p"), Some("b")),
                ],
            ),
        ],
    )
    .unwrap();
    assert!(s.coverage_complete);
    assert_eq!(s.totals.total().unwrap(), 10);
    assert_eq!(s.rows[0].messages.known, 2);
    let s = scan("grok-jsonl", "updates.jsonl", &[turn(Some("p"), None)]).unwrap();
    assert!(s.coverage_complete);
    assert_eq!(s.totals.total().unwrap(), 10);
    let first = turn(None, Some("a"));
    let mut conflict = first.clone();
    conflict["params"]["update"]["_meta"]["modelId"] = json!("different");
    assert_eq!(
        scan("grok-jsonl", "updates.jsonl", &[first, conflict])
            .unwrap_err()
            .0,
        "conflicting_replay"
    );
}

#[test]
fn grok_parent_calls_checked_and_never_repeated_per_model() {
    let mut event = turn(Some("p"), Some("e"));
    let u = &mut event["params"]["update"]["usage"];
    u["modelUsage"] = json!({"a":{"inputTokens":4,"outputTokens":1,"modelCalls":1},"b":{"inputTokens":4,"outputTokens":1,"modelCalls":1}});
    let s = scan("grok-jsonl", "updates.jsonl", &[event.clone()]).unwrap();
    assert_eq!(s.rows.len(), 2);
    assert_eq!(s.rows.iter().map(|r| r.messages.known).sum::<u64>(), 2);
    event["params"]["update"]["usage"]["modelCalls"] = json!(4);
    assert!(scan("grok-jsonl", "updates.jsonl", &[event.clone()]).is_err());
    event["params"]["update"]["usage"]["modelUsage"] =
        json!({"m":{"inputTokens":8,"outputTokens":2}});
    let s = scan("grok-jsonl", "updates.jsonl", &[event]).unwrap();
    assert_eq!(s.rows[0].messages.known, 4);
}

#[test]
fn kimi_request_session_model_and_orphan_mirror() {
    let row = json!({"type":"usage.record","usageScope":"turn","sessionId":"private-session","turnId":"t","messageId":"m","requestId":"private-a","time":1767283200000i64,"model":"kimi-code/kimi-for-coding","usage":{"inputOther":8,"output":2}});
    let mut other = row.clone();
    other["requestId"] = json!("private-b");
    let mut session = row.clone();
    session["sessionId"] = json!("private-different");
    let mut mirror = row.clone();
    mirror["type"] = json!("step.end");
    let s = repeated_scan(
        "kimi-jsonl",
        &[(
            "wire.jsonl",
            vec![mirror.clone(), row.clone(), row.clone(), other, session],
        )],
    )
    .unwrap();
    assert_eq!(s.totals.total().unwrap(), 30);
    assert_eq!(s.rows[0].model, "kimi-for-coding");
    assert!(s.coverage_complete);
    mirror["requestId"] = json!("missing");
    let s = repeated_scan("kimi-jsonl", &[("wire.jsonl", vec![row.clone(), mirror])]).unwrap();
    assert!(!s.coverage_complete);
    assert_eq!(s.sources[0].coverage.unclassified_usage_records, 1);
    assert_eq!(s.totals.total().unwrap(), 10);
    let parsed = parser::parse(
        format!("{row}\n").as_bytes(),
        "kimi-jsonl",
        &[("kimi-code/kimi-for-coding".into(), "custom".into())].into(),
        "file",
    )
    .unwrap();
    assert_eq!(parsed.records[0].model, "custom");
}

#[test]
fn vscode_and_cli_copilot_spans_share_identity_and_exclude_logs() {
    let raw = json!({"resource":{"attributes":{"service.name":"copilot-chat"}},"kind":2,"name":"chat m","traceId":"private-trace","spanId":"private-span","endTime":[1767283200,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"m","gen_ai.usage.input_tokens":8,"gen_ai.usage.output_tokens":2}});
    let mut cli = raw.clone();
    cli["type"] = json!("span");
    let mut log = raw.clone();
    log["type"] = json!("log");
    log["spanId"] = json!("log");
    let mut second = raw.clone();
    second["spanId"] = json!("second");
    let s = repeated_scan(
        "copilot-otel",
        &[("trace.jsonl", vec![cli, raw, log, second])],
    )
    .unwrap();
    assert_eq!(s.totals.total().unwrap(), 20);
    assert!(s.coverage_complete);
}

#[test]
fn grok_partial_counts_preserve_unknown_and_reject_impossible_parent() {
    let mut e = turn(Some("p"), None);
    e["params"]["update"]["usage"]["modelUsage"] = json!({"x":{"inputTokens":4,"outputTokens":1,"modelCalls":1},"y":{"inputTokens":4,"outputTokens":1}});
    let s = scan("grok-jsonl", "updates.jsonl", &[e.clone()]).unwrap();
    assert_eq!(s.rows.iter().map(|r| r.messages.known).sum::<u64>(), 1);
    assert!(!s.rows.iter().all(|r| r.messages.complete));
    e["params"]["update"]["usage"]["modelCalls"] = json!(1);
    assert_eq!(
        scan("grok-jsonl", "updates.jsonl", &[e]).unwrap_err().0,
        "invalid_token_field"
    );
}

#[test]
fn kimi_mirror_must_belong_to_same_turn() {
    let row = json!({"type":"usage.record","usageScope":"turn","time":1767283200000i64,"turnId":"first","requestId":"r","model":"m","usage":{"inputOther":8,"output":2}});
    let mut step = row.clone();
    step["type"] = json!("step.end");
    step["turnId"] = json!("other");
    let s = scan("kimi-jsonl", "wire.jsonl", &[row, step]).unwrap();
    assert_eq!(s.sources[0].coverage.unclassified_usage_records, 1);
    assert!(!s.coverage_complete);
}

#[test]
fn pi_subsets_keep_parent_totals_and_report_bad_breakdowns() {
    let mut row = json!({"type":"message","id":"m","timestamp":"2026-01-01T00:00:00Z","message":{"role":"assistant","model":"local:large","usage":{"input":9,"output":5,"reasoning":2,"cacheWrite":3,"cacheWrite1h":1,"totalTokens":17}}});
    let s = scan("pi-jsonl", "a.jsonl", &[row.clone()]).unwrap();
    assert!(s.coverage_complete);
    assert_eq!(s.totals.array(), [9, 0, 3, 3, 2]);
    row["message"]["usage"]["reasoning"] = json!(6);
    row["message"]["usage"]["cacheWrite1h"] = json!(4);
    let s = scan("pi-jsonl", "a.jsonl", &[row]).unwrap();
    assert!(!s.coverage_complete);
    assert_eq!(s.totals.array(), [9, 0, 3, 5, 0]);
    assert_eq!(s.sources[0].coverage.invalid_cache_ttl_records, 1);
    assert_eq!(s.sources[0].coverage.unclassified_usage_records, 1);
}
