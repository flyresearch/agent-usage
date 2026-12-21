use agent_usage::discover;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

mod support;

const MAGPIE: &str = ".local/share/codex-magpie/codex/sessions";

fn usage(input: u64, output: u64) -> Value {
    json!({"input_tokens":input,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":output,"reasoning_output_tokens":0,"total_tokens":input+output})
}

// Minimal synthetic Codex rollout: one response record plus its token_count mirror.
fn rollout(dir: &Path, name: &str, id: &str, input: u64, output: u64) {
    fs::create_dir_all(dir).unwrap();
    let turn = format!("{id}-turn");
    let rows = [
        json!({"type":"turn_context","payload":{"turn_id":turn,"model":"synthetic-model"}}),
        json!({"type":"token_usage_record","timestamp":"2026-12-01T00:00:00Z","payload":{"thread_id":format!("{id}-thread"),"turn_id":turn,"session_id":format!("{id}-session"),"root_turn_id":turn,"response_id":id,"usage":usage(input,output),"turn_token_usage":usage(input,output),"thread_token_usage":usage(input,output)}}),
        json!({"type":"event_msg","timestamp":"2026-12-01T00:00:01Z","payload":{"type":"token_count","info":{"last_token_usage":usage(input,output),"total_token_usage":usage(input,output)}}}),
    ];
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(dir.join(name), body).unwrap();
}

fn run(home: &Path, args: &[&str]) -> Value {
    let out = Command::new(support::binary())
        .env("HOME", home)
        .env_remove("CODEX_HOME")
        .env_remove("XDG_DATA_HOME")
        .args(args)
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn discover_reports_codex_magpie_separately_from_native_codex() {
    let home = TempDir::new().unwrap();
    let root = home.path();
    fs::create_dir_all(root.join(".codex/sessions")).unwrap();
    fs::create_dir_all(root.join(MAGPIE)).unwrap();
    // Wrapper home and other CODEX_HOME files are not session roots.
    fs::create_dir_all(root.join(".local/share/codex-magpie/home/.codex/sessions")).unwrap();

    let report = discover::discover_in_home(root, false).unwrap();
    let found: Vec<(&str, &str)> = report
        .sources
        .iter()
        .map(|s| (s.id.as_str(), s.adapter.as_str()))
        .collect();
    assert_eq!(
        found,
        vec![("codex", "codex-jsonl"), ("codex-magpie", "codex-jsonl")]
    );
    let magpie = &report.sources[1];
    assert_eq!(
        magpie.paths,
        vec![fs::canonicalize(root.join(MAGPIE)).unwrap()]
    );
}

#[test]
fn codex_magpie_auto_resolves_each_collection_with_codex_accounting() {
    let t = TempDir::new().unwrap();
    let home = t.path().join("home");
    let state = t.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();
    let config = state.join("config.json");
    let cache = state.join("cache.json");
    let body = json!({"schema_version":1,"host_id":"fixture","sources":[
        {"id":"codex","adapter":"codex-jsonl","paths":[home.join(".codex/sessions")]},
        {"id":"codex-magpie","adapter":"codex-magpie-auto","paths":[]}
    ]})
    .to_string();
    fs::write(&config, &body).unwrap();
    rollout(
        &home.join(".codex/sessions/2026/12/01"),
        "rollout-a.jsonl",
        "native",
        100,
        10,
    );
    let collect = |home: &Path| {
        run(
            home,
            &[
                "collect",
                "--config",
                config.to_str().unwrap(),
                "--cache",
                cache.to_str().unwrap(),
            ],
        )
    };

    // Not installed on this machine: a visible failure, never a zero.
    let missing = collect(&home);
    assert_eq!(missing["error"], "source_missing");
    assert_eq!(missing["source_id"], "codex-magpie");

    let identity = run(&home, &["config-id", "--config", config.to_str().unwrap()])
        ["configuration_fingerprint"]
        .clone();
    rollout(
        &home.join(MAGPIE).join("2026/12/01"),
        "rollout-b.jsonl",
        "magpie",
        40,
        5,
    );
    // A copy outside the known root (e.g. an archive) is never scanned.
    rollout(
        &home.join("archive").join(MAGPIE),
        "rollout-c.jsonl",
        "archived",
        999,
        1,
    );
    let first = collect(&home);
    assert_eq!(first["complete"], true, "{first}");
    assert_eq!(first["configuration_fingerprint"], identity);
    assert_eq!(first["sources"][0]["files"], 1);
    assert_eq!(first["sources"][1]["source_id"], "codex-magpie");
    assert_eq!(first["sources"][1]["files"], 1);
    assert_eq!(first["totals"]["input"], 140);
    assert_eq!(first["totals"]["output"], 15);
    let magpie_rows: Vec<&Value> = first["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["source_id"] == "codex-magpie")
        .collect();
    assert_eq!(magpie_rows.len(), 1);
    assert_eq!(magpie_rows[0]["agent"], "codex");
    assert_eq!(magpie_rows[0]["model"], "synthetic-model");
    assert_eq!(magpie_rows[0]["messages"]["known"], 1);

    // New sessions are picked up on the next run; unchanged files hit the cache.
    rollout(
        &home.join(MAGPIE).join("2026/12/02"),
        "rollout-d.jsonl",
        "magpie-2",
        2,
        1,
    );
    let second = collect(&home);
    assert_eq!(second["sources"][1]["files"], 2);
    assert_eq!(second["sources"][1]["cache_hits"], 1);
    assert_eq!(second["totals"]["input"], 142);
    assert_eq!(second["configuration_fingerprint"], identity);
    assert_eq!(fs::read_to_string(&config).unwrap(), body);
}

#[test]
fn codex_magpie_auto_rejects_a_duplicate_manual_root() {
    let t = TempDir::new().unwrap();
    let home = t.path().join("home");
    let state = t.path().join("state");
    fs::create_dir_all(&state).unwrap();
    rollout(&home.join(MAGPIE), "rollout-a.jsonl", "magpie", 3, 1);
    let config = state.join("config.json");
    let run_with = |sources: Value| {
        fs::write(
            &config,
            json!({"schema_version":1,"host_id":"fixture","sources":sources}).to_string(),
        )
        .unwrap();
        run(&home, &["collect", "--config", config.to_str().unwrap()])
    };

    // The legacy manual source for the same root would double count.
    let dup = run_with(json!([
        {"id":"manual","adapter":"codex-jsonl","paths":[home.join(MAGPIE)]},
        {"id":"codex-magpie","adapter":"codex-magpie-auto","paths":[]}
    ]));
    assert_eq!(dup["error"], "overlapping_paths");

    // Listing the same root as an extra path of the auto source reads it once.
    let same = run_with(json!([
        {"id":"codex-magpie","adapter":"codex-magpie-auto","paths":[home.join(MAGPIE)]}
    ]));
    assert_eq!(same["complete"], true, "{same}");
    assert_eq!(same["sources"][0]["files"], 1);
    assert_eq!(same["totals"]["input"], 3);
}
