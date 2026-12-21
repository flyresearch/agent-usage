use agent_usage::{collector, discover, Config};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

#[test]
fn discover_empty_home_returns_empty_sources() {
    let home = TempDir::new().unwrap();
    let report = discover::discover_in_home(home.path(), false).unwrap();
    assert_eq!(report.schema_version, 1);
    assert_eq!(report.kind, "discovered_sources");
    assert!(report.sources.is_empty());
    assert!(!report.notes.is_empty());
}

#[test]
fn discover_finds_known_standard_sources_and_passes_collector_validation() {
    let home = TempDir::new().unwrap();
    let root = home.path();
    // Rule-matched roots need evidence of sessions, not just the directory.
    fs::create_dir_all(root.join(".codex/sessions/2026/12/01")).unwrap();
    fs::write(root.join(".codex/sessions/2026/12/01/rollout-a.jsonl"), b"").unwrap();
    fs::create_dir_all(root.join(".claude/projects/-p")).unwrap();
    fs::write(root.join(".claude/projects/-p/s.jsonl"), b"").unwrap();
    fs::create_dir_all(root.join(".workbuddy/projects")).unwrap();
    fs::create_dir_all(root.join(".codebuddy/projects")).unwrap();
    fs::create_dir_all(root.join(".gemini/antigravity-cli/conversations")).unwrap();
    fs::create_dir_all(root.join(".hermes")).unwrap();
    fs::write(root.join(".hermes/state.db"), b"").unwrap();
    fs::create_dir_all(root.join(".openclaw/codex/sessions")).unwrap();
    fs::write(root.join(".openclaw/state.db"), b"").unwrap();
    fs::create_dir_all(root.join(".dsh/sessions")).unwrap();
    // Unrelated / archive / credential files must never be discovered.
    fs::create_dir_all(root.join("Backups/.codex/sessions")).unwrap();
    fs::write(root.join(".codex/auth.json"), b"{}").unwrap();

    let report = discover::discover_in_home(root, false).unwrap();
    let ids: Vec<&str> = report
        .sources
        .iter()
        .map(|s| s.id.split('.').next().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![
            "codex",
            "claude",
            "workbuddy",
            "agy",
            "hermes",
            "openclaw",
            "openclaw-codex",
            "dsh"
        ]
    );
    let wb = report.sources.iter().find(|s| s.id == "workbuddy").unwrap();
    assert_eq!(wb.adapter, "workbuddy-jsonl");
    assert_eq!(wb.paths.len(), 2);
    let dsh = report.sources.iter().find(|s| s.id == "dsh").unwrap();
    assert_eq!(dsh.adapter, "dsh-jsonl");
    assert_eq!(dsh.paths.len(), 1);

    // Discovered sources must satisfy the collector's own validation rules.
    let cfg = Config {
        model_fallbacks: Default::default(),
        schema_version: 1,
        host_id: "synthetic-host".to_string(),
        sources: report.sources,
        model_aliases: BTreeMap::new(),
        model_name_policy: None,
    };
    collector::validate_sources(&cfg).unwrap();
}

#[cfg(unix)]
#[test]
fn discover_deduplicates_overlapping_symlink_sources() {
    use std::os::unix::fs::symlink;

    let home = TempDir::new().unwrap();
    let root = home.path();
    fs::create_dir_all(root.join(".codex/sessions")).unwrap();
    fs::write(root.join(".codex/sessions/rollout-a.jsonl"), b"").unwrap();
    fs::create_dir_all(root.join(".openclaw/codex")).unwrap();
    // Point openclaw-codex to the same physical directory as codex.
    symlink(
        root.join(".codex/sessions"),
        root.join(".openclaw/codex/sessions"),
    )
    .unwrap();

    let report = discover::discover_in_home(root, false).unwrap();
    assert_eq!(report.sources.len(), 1);
    assert!(report.sources[0].id.starts_with("codex."));
    assert_eq!(report.sources[0].adapter, "codex-jsonl");
}

#[cfg(unix)]
#[test]
fn discover_skips_unreadable_directory() {
    use std::os::unix::fs::PermissionsExt;

    let home = TempDir::new().unwrap();
    let root = home.path();
    let locked = root.join(".codex/sessions");
    fs::create_dir_all(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

    let report = discover::discover_in_home(root, false).unwrap();
    // Restore permissions so TempDir cleanup succeeds.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(report.sources.is_empty());
}

#[test]
fn discover_cli_runs_and_rejects_invalid_home() {
    let bin = env!("CARGO_BIN_EXE_agent-usage");
    let home = TempDir::new().unwrap();
    fs::create_dir_all(home.path().join(".workbuddy/projects")).unwrap();

    let ok = Command::new(bin)
        .args(["discover", "--home"])
        .arg(home.path())
        .output()
        .unwrap();
    assert!(ok.status.success());
    let payload: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(payload["schema_version"], 1);
    assert_eq!(payload["kind"], "discovered_sources");
    assert_eq!(payload["sources"][0]["id"], "workbuddy");
    assert_eq!(payload["sources"][0]["adapter"], "workbuddy-jsonl");

    let bad = Command::new(bin)
        .args(["discover", "--home", "relative/path"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let err_payload: Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert_eq!(err_payload["error"], "invalid_home_directory");
}

#[test]
fn opt_in_auto_rescans_pi_and_opencode_and_preserves_config_identity() {
    let t = TempDir::new().unwrap();
    let root = t.path();
    let home = root.join("home");
    let pi = home.join(".pi/agent/sessions");
    let other = root.join("custom-sessions");
    let free = home.join(".pi/free-agent/sessions");
    let profile = home
        .join(".pi/free-agent/model-profiles")
        .join("a".repeat(64))
        .join("sessions");
    let data = root.join("xdg/opencode");
    let legacy = home.join(".local/share/opencode/storage/message");
    let file = root.join("config");
    let cache = root.join("cache");
    let config = serde_json::json!({"schema_version":1,"host_id":"local","sources":[
        {"id":"pi","adapter":"pi-auto","paths":[]},{"id":"oc","adapter":"opencode-auto","paths":[]}
    ]});
    fs::write(&file, config.to_string()).unwrap();
    let run = |mode: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-usage"));
        cmd.env("HOME", &home)
            .env("PI_CODING_AGENT_DIR", home.join(".pi/agent"))
            .env("PI_CODING_AGENT_SESSION_DIR", &other)
            .env("XDG_DATA_HOME", root.join("xdg"))
            .env("OPENCODE_DB", "custom.db")
            .args([mode, "--config"])
            .arg(&file);
        if mode == "collect" {
            cmd.arg("--cache").arg(&cache);
        }
        let result = cmd.output().unwrap();
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let identity = run("config-id")["configuration_fingerprint"].clone();
    // Not used on this host yet: reported empty, never a real zero.
    let missing = run("collect");
    assert_eq!(missing["complete"], true, "{missing}");
    // No location at all is not a coverage gap.
    assert_eq!(missing["coverage_complete"], true);
    let status = |s: &Value, id: &str| {
        s["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["source_id"] == id)
            .map(|x| (x["status"].clone(), x["files"].clone()))
    };
    assert_eq!(status(&missing, "pi"), Some((json!("empty"), json!(0))));
    assert_eq!(status(&missing, "oc"), Some((json!("empty"), json!(0))));
    assert_eq!(missing["configuration_fingerprint"], identity);
    let add = |path: &std::path::Path, id: &str| {
        fs::create_dir_all(path).unwrap();
        let row = serde_json::json!({"type":"message","id":id,"timestamp":"2026-12-01T12:00:00Z","message":{"role":"assistant","model":"vendor/model:free","usage":{"input":4,"output":6,"reasoning":2,"totalTokens":10}}});
        fs::write(path.join("a.jsonl"), format!("{row}\n")).unwrap();
    };
    add(&pi, "a");
    add(&other, "b");
    fs::create_dir_all(&legacy).unwrap();
    let m = serde_json::json!({"id":"msg","role":"assistant","modelID":"test:12b","time":{"created":1767283200000i64},"tokens":{"input":3,"output":1,"cache":{"read":0,"write":0}}});
    fs::write(legacy.join("a.json"), m.to_string()).unwrap();
    let first = run("collect");
    assert_eq!(first["sources"][0]["files"], 2);
    assert_eq!(first["configuration_fingerprint"], identity);
    add(&free, "c");
    add(&profile, "d");
    add(&home.join("archive/.pi/agent/sessions"), "no");
    fs::create_dir_all(&data).unwrap();
    for name in ["custom.db", "opencode.db", "opencode-next.db"] {
        let db = rusqlite::Connection::open(data.join(name)).unwrap();
        db.execute_batch("CREATE TABLE message(id TEXT,data TEXT)")
            .unwrap();
        db.execute("INSERT INTO message VALUES('msg',?1)", [m.to_string()])
            .unwrap();
    }
    fs::write(data.join("opencode-backup.db"), "not a database").unwrap();
    let second = run("collect");
    assert_eq!(second["configuration_fingerprint"], identity);
    assert_eq!(second["coverage_complete"], true);
    assert_eq!(second["sources"][0]["files"], 4);
    assert_eq!(second["sources"][1]["files"], 4);
    assert_eq!(second["totals"]["reasoning"], 8);
    assert_eq!(second["totals"]["output"], 17);
    assert_eq!(second["totals"]["input"], 19);
    let warm = run("collect");
    assert_eq!(warm["rows"], second["rows"]);
    assert_eq!(warm["sources"][0]["cache_hits"], 4);
    assert_eq!(warm["sources"][1]["cache_hits"], 1);
    assert_eq!(fs::read_to_string(file).unwrap(), config.to_string());
}

#[test]
fn fixed_location_auto_sources_before_and_after_first_use() {
    let t = TempDir::new().unwrap();
    let home = t.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let file = t.path().join("config");
    let cache = t.path().join("cache");
    let autos = [
        "qwen",
        "grok",
        "gemini",
        "dsh",
        "workbuddy",
        "agy",
        "hermes",
    ];
    let write = |extra: Option<&std::path::Path>| {
        let sources: Vec<Value> = autos
            .iter()
            .map(|a| {
                let paths: Vec<Value> = match (a, extra) {
                    (&"qwen", Some(p)) => vec![json!(p)],
                    _ => vec![],
                };
                json!({"id":a,"adapter":format!("{a}-auto"),"paths":paths})
            })
            .collect();
        let config = json!({"schema_version":1,"host_id":"local","sources":sources});
        fs::write(&file, config.to_string()).unwrap();
    };
    let run = |mode: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_agent-usage"));
        cmd.env("HOME", &home)
            .env_remove("DSH_HOME")
            .env_remove("XDG_DATA_HOME")
            .args([mode, "--config"])
            .arg(&file);
        if mode == "collect" {
            cmd.arg("--cache").arg(&cache);
        }
        serde_json::from_slice::<Value>(&cmd.output().unwrap().stdout).unwrap()
    };
    let status = |s: &Value, id: &str| {
        s["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["source_id"] == id)
            .map(|x| x["status"].as_str().unwrap().to_string())
            .unwrap()
    };
    write(None);
    let identity = run("config-id")["configuration_fingerprint"].clone();

    // None of the harnesses has been used: every source is empty and the host
    // has no coverage gap.
    let none = run("collect");
    assert_eq!(none["complete"], true, "{none}");
    assert_eq!(none["coverage_complete"], true);
    for a in autos {
        assert_eq!(status(&none, a), "empty", "{a}");
    }

    // A location that exists without logs keeps the export gap rule.
    fs::create_dir_all(home.join(".grok/sessions")).unwrap();
    let bare = run("collect");
    assert_eq!(bare["complete"], true, "{bare}");
    assert_eq!(status(&bare, "grok"), "empty");
    assert_eq!(bare["coverage_complete"], false);
    fs::remove_dir_all(home.join(".grok")).unwrap();

    // First use: the source becomes the concrete adapter and counts usage.
    let chats = home.join(".qwen/projects/p/chats");
    fs::create_dir_all(&chats).unwrap();
    let q = json!({"type":"assistant","sessionId":"s","timestamp":"2026-01-01T00:00:00Z","model":"fixture","usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":4,"cachedContentTokenCount":3,"thoughtsTokenCount":2,"totalTokenCount":16}});
    fs::write(chats.join("q.jsonl"), format!("{q}\n")).unwrap();
    let used = run("collect");
    assert_eq!(used["complete"], true, "{used}");
    assert_eq!(used["coverage_complete"], true);
    assert_eq!(status(&used, "qwen"), "ok");
    assert_eq!(used["totals"]["input"], 7);
    assert!(used["rows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["agent"] == "qwen"));
    assert_eq!(run("config-id")["configuration_fingerprint"], identity);

    // An explicit extra path is still required to exist.
    write(Some(&t.path().join("absent")));
    let missing = run("collect");
    assert_eq!(missing["error"], "source_missing", "{missing}");
    assert_eq!(missing["source_id"], "qwen");
}
