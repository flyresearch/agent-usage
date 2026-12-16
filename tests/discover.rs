use agent_usage::{collector, discover, Config};
use serde_json::Value;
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
    fs::create_dir_all(root.join(".codex/sessions")).unwrap();
    fs::create_dir_all(root.join(".claude/projects")).unwrap();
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
    let ids: Vec<&str> = report.sources.iter().map(|s| s.id.as_str()).collect();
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
    fs::create_dir_all(root.join(".openclaw/codex")).unwrap();
    // Point openclaw-codex to the same physical directory as codex.
    symlink(
        root.join(".codex/sessions"),
        root.join(".openclaw/codex/sessions"),
    )
    .unwrap();

    let report = discover::discover_in_home(root, false).unwrap();
    assert_eq!(report.sources.len(), 1);
    assert_eq!(report.sources[0].id, "codex");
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
