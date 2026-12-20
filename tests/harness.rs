use agent_usage::*;
use serde_json::json;
use std::{fs, path::Path};

fn config(root: &Path, adapter: &str) -> Config {
    Config {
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
