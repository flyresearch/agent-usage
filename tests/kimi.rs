mod support;
use agent_usage::*;
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn header() -> Value {
    json!({"type":"metadata","protocol_version":"1.5"})
}
fn usage(input: u64) -> Value {
    json!({"inputOther":input,"inputCacheRead":2,"inputCacheCreation":1,"output":4})
}
fn charge(agent: &str, scope: &str, input: u64) -> Value {
    json!({"type":"usage.record","agentId":agent,"usageScope":scope,"time":1767283200500i64,"model":"local","usage":usage(input)})
}
fn step(agent: &str, uuid: &str, input: u64) -> Vec<Value> {
    vec![
        json!({"type":"context.append_loop_event","agentId":agent,"event":{"type":"step.begin","uuid":uuid,"turnId":0,"step":1}}),
        charge(agent, "turn", input),
        json!({"type":"context.append_loop_event","agentId":agent,"event":{"type":"step.end","uuid":uuid,"turnId":0,"step":1,"messageId":"private-response","model":"vendor/model:tag","finishReason":"end_turn","usage":usage(input)}}),
    ]
}
fn write(path: &Path, rows: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        rows.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )
    .unwrap();
}
fn config(dir: &Path) -> Config {
    serde_json::from_value(json!({"schema_version":1,"host_id":"fixture","sources":[{"id":"kimi","adapter":"kimi-jsonl","paths":[dir]}]})).unwrap()
}

#[test]
fn fork_replay_tool_steps_and_actual_model_survive_warm_cache() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let mut rows = vec![header()];
    rows.extend(step("main", "private-a", 10));
    write(&logs.join("original/wire.jsonl"), &rows);
    let cache = dir.path().join("cache");
    let mut cfg = config(&logs);
    assert_eq!(
        collect(&cfg, Some(&cache)).unwrap().totals.total().unwrap(),
        17
    );
    rows.extend(step("main", "private-b", 10));
    write(&logs.join("fork/wire.jsonl"), &rows);
    for hits in [1, 2] {
        let s = collect(&cfg, Some(&cache)).unwrap();
        assert_eq!(s.sources[0].cache_hits, hits);
        assert!(s.coverage_complete);
        assert_eq!(s.totals.array(), [20, 4, 2, 8, 0]);
        assert_eq!(s.rows.len(), 1);
        assert_eq!(s.rows[0].model, "vendor/model:tag");
        assert_eq!(s.rows[0].messages.known, 2);
        assert_eq!(s.rows[0].execution_role.as_deref(), Some("main"));
        fleet::validate_snapshot(&s).unwrap();
        assert!(!fs::read_to_string(&cache).unwrap().contains("private-"));
    }
    cfg.model_aliases.insert("local".into(), "override".into());
    assert_eq!(collect(&cfg, None).unwrap().rows[0].model, "override");
    rows[2]["usage"] = usage(11);
    rows[3]["event"]["usage"] = usage(11);
    write(&logs.join("fork/wire.jsonl"), &rows);
    assert_eq!(collect(&cfg, None).unwrap_err().0, "conflicting_replay");
}

#[test]
fn child_summary_needs_matching_wire_across_cache_hits() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let child = logs.join("child/wire.jsonl");
    let cache = dir.path().join("cache");
    let cfg = config(&logs);
    let mut rows = step("main", "parent", 8);
    rows.insert(
        2,
        json!({"type":"subagent.completed","subagentId":"private-child","usage":usage(12)}),
    );
    write(&logs.join("main/wire.jsonl"), &rows);
    let missing = collect(&cfg, Some(&cache)).unwrap();
    assert_eq!(missing.sources[0].coverage.unclassified_usage_records, 1);
    assert_eq!(missing.totals.total().unwrap(), 15);
    write(&child, &step("private-child", "sub", 12));
    for hits in [1, 2] {
        let s = collect(&cfg, Some(&cache)).unwrap();
        assert_eq!(s.sources[0].cache_hits, hits);
        assert_eq!(s.totals.total().unwrap(), 34);
        assert!(s.coverage_complete);
        assert!(s
            .rows
            .iter()
            .any(|r| r.execution_role.as_deref() == Some("subagent") && r.tokens.input == 12));
    }
    assert!(!fs::read_to_string(&cache)
        .unwrap()
        .contains("private-child"));
    write(&child, &step("private-child", "sub", 13));
    assert!(!collect(&cfg, Some(&cache)).unwrap().coverage_complete);
    fs::remove_file(child).unwrap();
    assert!(!collect(&cfg, Some(&cache)).unwrap().coverage_complete);
}

#[test]
fn compaction_prediction_and_cancellation_are_distinct_from_turns() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let mut rows = vec![
        header(),
        json!({"type":"turn.prompt","agentId":"main","promptId":"private-prompt"}),
        json!({"type":"full_compaction.begin","agentId":"main"}),
        charge("main", "session", 10),
        json!({"type":"full_compaction.complete","agentId":"main"}),
        charge("main", "prediction", 2),
    ];
    rows.extend(step("main", "s", 9));
    write(&dir.path().join("a/wire.jsonl"), &rows);
    write(&dir.path().join("b/wire.jsonl"), &rows);
    let s = collect(&cfg, None).unwrap();
    assert_eq!(s.totals.total().unwrap(), 42);
    assert!(s.coverage_complete);
    assert!(s
        .rows
        .iter()
        .any(|r| r.usage_kind.as_deref() == Some("auxiliary") && r.messages.known == 2));
    rows.extend([
        json!({"type":"full_compaction.begin","agentId":"main"}),
        json!({"type":"full_compaction.cancel","agentId":"main"}),
    ]);
    write(&dir.path().join("b/wire.jsonl"), &rows);
    let s = collect(&cfg, None).unwrap();
    assert_eq!(s.sources[0].coverage.failed_call_records, 1);
    assert!(!s.coverage_complete);
    assert_eq!(s.totals.total().unwrap(), 42);
}

#[test]
fn uncertain_or_orphan_step_never_invents_a_model_or_call() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let path = dir.path().join("wire.jsonl");
    let mut rows = step("main", "x", 3);
    rows[2]["event"]["usage"] = usage(99);
    write(&path, &rows);
    let s = collect(&cfg, None).unwrap();
    assert_eq!(s.rows[0].model, "local");
    assert_eq!(s.totals.total().unwrap(), 10);
    assert!(!s.coverage_complete);
    write(&path, &rows[..2]);
    assert_eq!(
        collect(&cfg, None).unwrap().sources[0]
            .coverage
            .pending_files,
        1
    );
    write(&path, &rows[2..]);
    let s = collect(&cfg, None).unwrap();
    assert!(s.rows.is_empty() && !s.coverage_complete);
    rows[1]["usage"]["output"] = json!(-1);
    write(&path, &rows);
    assert_eq!(collect(&cfg, None).unwrap_err().0, "invalid_token_field");
}

#[test]
fn auto_discovers_legacy_and_modern_overrides_and_ignores_context() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let file = home.join("config");
    fs::write(&file,json!({"schema_version":1,"host_id":"fixture","sources":[{"id":"kimi","adapter":"kimi-auto","paths":[]}]}).to_string()).unwrap();
    let run = || {
        let r = Command::new(support::binary())
            .env("HOME", home)
            .env("KIMI_CODE_HOME", home.join("custom"))
            .env("KIMI_SHARE_DIR", home.join(".kimi"))
            .args(["collect", "--config"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(r.status.success());
        serde_json::from_slice::<Snapshot>(&r.stdout).unwrap()
    };
    let legacy = home.join(".kimi/sessions/group/session");
    write(
        &legacy.join("wire.jsonl"),
        &[
            json!({"timestamp":1767283200,"message":{"type":"StatusUpdate","payload":{"message_id":"old","token_usage":{"input_other":5,"output":2}}}}),
        ],
    );
    fs::write(legacy.join("context.jsonl"), "not usage").unwrap();
    let s = run();
    assert_eq!(s.sources[0].files, 1);
    assert_eq!(s.rows[0].model, "unknown");
    write(
        &home.join(".kimi-code/sessions/ws/session/agents/main/wire.jsonl"),
        &step("main", "new", 4),
    );
    write(
        &home.join("custom/sessions/ws/session/agents/main/wire.jsonl"),
        &step("main", "custom", 1),
    );
    let s = run();
    assert_eq!(s.sources[0].files, 3);
    assert_eq!(s.totals.total().unwrap(), 26);
}

#[test]
fn fleet_worker_sees_kimi_code_home_and_reuses_the_same_projection() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    let source = home.join("collector");
    let profile = home.join("profile");
    write(
        &profile.join("sessions/project/test/agents/main/wire.jsonl"),
        &step("main", "batch", 12),
    );
    fs::create_dir(&source).unwrap();
    fs::write(source.join("cfg"),json!({"schema_version":1,"host_id":"example","sources":[{"id":"kimi","adapter":"kimi-auto","paths":[]}]}).to_string()).unwrap();
    fs::write(home.join("fleet"),json!({"schema_version":1,"hosts":[{"host_id":"example","transport":{"kind":"local","executable":support::binary(),"config":source.join("cfg"),"cache":source.join("cache")}}]}).to_string()).unwrap();
    for reused in [false, true] {
        let result = Command::new(support::binary())
            .env("HOME", home)
            .env("KIMI_CODE_HOME", &profile)
            .env_remove("KIMI_SHARE_DIR")
            .current_dir(home)
            .args(["fleet-sync", "--config", "fleet", "--store", "store"])
            .output()
            .unwrap();
        assert!(result.status.success());
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["complete"], true);
        assert_eq!(report["totals"]["input"], 12);
        assert_eq!(
            report["hosts"][0]["snapshot"]["reuse_age_ms"].is_u64(),
            reused
        );
    }
}
