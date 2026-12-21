//! Directory-rule discovery (`codex-auto` / `claude-auto`) against synthetic
//! homes. Every collection runs the real CLI; `discover` runs the library.
use agent_usage::{collector, discover, Config};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

mod support;

const NATIVE: &str = ".codex/sessions";
// A wrapper running Codex with its own CODEX_HOME under the XDG data dir.
const WRAPPED: &str = ".local/share/some-wrapper/codex/sessions";

fn usage(input: u64, output: u64) -> Value {
    json!({"input_tokens":input,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":output,"reasoning_output_tokens":0,"total_tokens":input+output})
}

/// Minimal Codex rollout (response record + token_count mirror) in the dated
/// `sessions/YYYY/MM/DD` layout.
fn rollout(sessions: &Path, day: &str, id: &str, input: u64, output: u64) {
    let dir = sessions.join("2026/12").join(day);
    fs::create_dir_all(&dir).unwrap();
    let turn = format!("{id}-turn");
    let rows = [
        json!({"type":"turn_context","payload":{"turn_id":turn,"model":"synthetic-model"}}),
        json!({"type":"token_usage_record","timestamp":format!("2026-12-{day}T00:00:00Z"),"payload":{"thread_id":format!("{id}-thread"),"turn_id":turn,"session_id":format!("{id}-session"),"root_turn_id":turn,"response_id":id,"usage":usage(input,output),"turn_token_usage":usage(input,output),"thread_token_usage":usage(input,output)}}),
        json!({"type":"event_msg","timestamp":format!("2026-12-{day}T00:00:01Z"),"payload":{"type":"token_count","info":{"last_token_usage":usage(input,output),"total_token_usage":usage(input,output)}}}),
    ];
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(
        dir.join(format!("rollout-2026-12-{day}T00-00-00-{id}.jsonl")),
        body,
    )
    .unwrap();
}

fn claude(projects: &Path, id: &str, input: u64, output: u64) {
    let dir = projects.join("-synthetic-project");
    fs::create_dir_all(&dir).unwrap();
    let row = json!({"type":"assistant","timestamp":"2026-12-01T00:00:00Z","requestId":format!("{id}-request"),"message":{"id":id,"model":"fixture-model","usage":{"input_tokens":input,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":output}}});
    fs::write(dir.join(format!("{id}.jsonl")), format!("{row}\n")).unwrap();
}

struct Lab {
    _t: TempDir,
    home: PathBuf,
    outside: PathBuf,
    config: PathBuf,
    cache: PathBuf,
}

impl Lab {
    fn new() -> Self {
        let t = TempDir::new().unwrap();
        let root = fs::canonicalize(t.path()).unwrap();
        let (home, outside, state) = (root.join("u"), root.join("srv"), root.join("state"));
        for d in [&home, &outside, &state] {
            fs::create_dir_all(d).unwrap();
        }
        Self {
            _t: t,
            home,
            outside,
            config: state.join("config.json"),
            cache: state.join("cache.json"),
        }
    }
    fn write(&self, sources: Value) -> String {
        let body = json!({"schema_version":1,"host_id":"fixture","sources":sources}).to_string();
        fs::write(&self.config, &body).unwrap();
        body
    }
    fn run(&self, args: &[&str], env: &[(&str, &Path)]) -> Value {
        let mut cmd = Command::new(support::binary());
        cmd.env("HOME", &self.home);
        for var in [
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
        ] {
            cmd.env_remove(var);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.args(args).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }
    fn collect(&self) -> Value {
        self.collect_env(&[])
    }
    fn collect_env(&self, env: &[(&str, &Path)]) -> Value {
        let (config, cache) = (self.config.to_str().unwrap(), self.cache.to_str().unwrap());
        self.run(&["collect", "--config", config, "--cache", cache], env)
    }
}

fn source<'a>(snapshot: &'a Value, id: &str) -> &'a Value {
    snapshot["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["source_id"] == id)
        .unwrap_or_else(|| panic!("no source {id} in {snapshot}"))
}

fn ids(snapshot: &Value) -> Vec<String> {
    snapshot["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["source_id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn discover_matches_layouts_anywhere_under_home_and_skips_copies() {
    let t = TempDir::new().unwrap();
    let home = fs::canonicalize(t.path()).unwrap();
    rollout(&home.join(NATIVE), "01", "a", 1, 1);
    rollout(&home.join(WRAPPED), "01", "b", 1, 1);
    // Older flat layout and a project-local CODEX_HOME are both Codex roots.
    fs::create_dir_all(home.join("work/proj/.codex-home/sessions")).unwrap();
    fs::write(
        home.join("work/proj/.codex-home/sessions/rollout-x.jsonl"),
        "",
    )
    .unwrap();
    claude(&home.join(".claude/projects"), "c", 1, 1);
    claude(&home.join(".claude-work/projects"), "d", 1, 1);

    // None of these may be discovered.
    rollout(&home.join("archive").join(NATIVE), "01", "x1", 1, 1);
    rollout(&home.join("Backups").join(NATIVE), "01", "x2", 1, 1);
    rollout(&home.join("node_modules/pkg/sessions"), "01", "x3", 1, 1);
    rollout(&home.join("Library/App").join(NATIVE), "01", "x4", 1, 1);
    rollout(
        &home.join(".local/share/some-wrapper/home").join(NATIVE),
        "01",
        "x5",
        1,
        1,
    );
    rollout(
        &home.join("mirror/home/ubuntu").join(NATIVE),
        "01",
        "x6",
        1,
        1,
    );
    rollout(&home.join(".openclaw/codex/sessions"), "01", "x7", 1, 1);
    rollout(&home.join("a/b/c/d/e/f/sessions"), "01", "x8", 1, 1);
    fs::create_dir_all(home.join("empty/sessions/2026/12/01")).unwrap();
    fs::create_dir_all(home.join("other/sessions/notes")).unwrap();
    fs::write(home.join("other/sessions/notes/rollout-y.jsonl"), "").unwrap();
    claude(&home.join(".qwen/projects"), "x9", 1, 1);
    #[cfg(unix)]
    {
        // A directory symlink loop and a linked copy are not followed.
        std::os::unix::fs::symlink(&home, home.join("loop")).unwrap();
        std::os::unix::fs::symlink(home.join(".codex"), home.join("linked-codex")).unwrap();
    }

    let report = discover::discover_in_home(&home, false).unwrap();
    let found: Vec<(String, &str, PathBuf)> = report
        .sources
        .iter()
        .map(|s| {
            assert_eq!(s.paths.len(), 1);
            let rel = s.paths[0].strip_prefix(&home).unwrap().to_path_buf();
            (s.id.clone(), s.adapter.as_str(), rel)
        })
        .collect();
    let rels: Vec<(&str, &Path)> = found.iter().map(|(_, a, p)| (*a, p.as_path())).collect();
    assert_eq!(
        rels,
        vec![
            ("codex-jsonl", Path::new(NATIVE)),
            ("codex-jsonl", Path::new(WRAPPED)),
            ("codex-jsonl", Path::new("work/proj/.codex-home/sessions")),
            ("claude-jsonl", Path::new(".claude/projects")),
            ("claude-jsonl", Path::new(".claude-work/projects")),
            // The fixed-location OpenClaw candidate still reports its own adapter.
            (
                "openclaw-codex-jsonl",
                Path::new(".openclaw/codex/sessions")
            ),
            // `projects/` outside a Claude config dir is not Claude.
            ("qwen-jsonl", Path::new(".qwen/projects")),
        ]
    );
    // IDs are path-free, distinct and depend only on the HOME-relative path.
    let rule_ids: Vec<&str> = found[..5].iter().map(|(id, _, _)| id.as_str()).collect();
    assert!(rule_ids[..3]
        .iter()
        .all(|id| id.starts_with("codex.") && id.len() == 14));
    assert!(rule_ids[3..].iter().all(|id| id.starts_with("claude.")));
    let unique: std::collections::BTreeSet<_> = rule_ids.iter().collect();
    assert_eq!(unique.len(), 5);
    let other = TempDir::new().unwrap();
    let other_home = fs::canonicalize(other.path()).unwrap();
    rollout(&other_home.join(WRAPPED), "02", "z", 1, 1);
    let again = discover::discover_in_home(&other_home, false).unwrap();
    assert_eq!(again.sources[0].id, rule_ids[1]);

    // Discovered sources pass collector validation as-is.
    let cfg = Config {
        model_fallbacks: Default::default(),
        schema_version: 1,
        host_id: "synthetic-host".into(),
        sources: report.sources,
        model_aliases: BTreeMap::new(),
        model_name_policy: None,
    };
    collector::validate_sources(&cfg).unwrap();
}

#[test]
fn rule_sources_rescan_each_collection_and_count_every_root_once() {
    let lab = Lab::new();
    let body = lab.write(json!([
        {"id":"codex","adapter":"codex-auto","paths":[lab.outside.join("*/agent")]},
        {"id":"claude","adapter":"claude-auto","paths":[]}
    ]));
    let config = lab.config.to_str().unwrap();
    let identity =
        lab.run(&["config-id", "--config", config], &[])["configuration_fingerprint"].clone();

    // A configured extra root that matches nothing is still a failure.
    let missing = lab.collect();
    assert_eq!(missing["error"], "source_missing", "{missing}");
    assert_eq!(missing["source_id"], "codex");

    rollout(&lab.home.join(NATIVE), "01", "native", 100, 10);
    rollout(&lab.home.join(WRAPPED), "01", "wrapped", 40, 5);
    claude(&lab.home.join(".claude/projects"), "claude-1", 7, 3);
    // The wildcard extra root must yield a Codex root of its own.
    fs::create_dir_all(lab.outside.join("one/agent")).unwrap();
    let extra = lab.collect();
    assert_eq!(extra["error"], "source_missing", "{extra}");
    rollout(
        &lab.outside.join("one/agent/.codex/sessions"),
        "01",
        "outside",
        2,
        1,
    );
    // An archived copy and a duplicate inside a skipped tree are never read.
    rollout(
        &lab.home.join("archive").join(NATIVE),
        "01",
        "archived",
        999,
        1,
    );

    let first = lab.collect();
    assert_eq!(first["complete"], true, "{first}");
    assert_eq!(first["configuration_fingerprint"], identity);
    let found = ids(&first);
    assert_eq!(found.len(), 4, "{found:?}");
    assert_eq!(
        found.iter().filter(|id| id.starts_with("codex.")).count(),
        3
    );
    assert_eq!(
        found.iter().filter(|id| id.starts_with("claude.")).count(),
        1
    );
    assert_eq!(first["totals"]["input"], 149);
    assert_eq!(first["totals"]["output"], 19);
    for row in first["rows"].as_array().unwrap() {
        let id = row["source_id"].as_str().unwrap();
        let agent = if id.starts_with("codex.") {
            "codex"
        } else {
            "claude"
        };
        assert_eq!(row["agent"], agent);
        assert_eq!(row["messages"]["known"], 1);
    }

    // IDs match what `discover` reports for the same HOME.
    let report = discover::discover_in_home(&lab.home, false).unwrap();
    for s in &report.sources {
        assert!(found.contains(&s.id), "{} missing", s.id);
    }

    // A new root appears on the next run; unchanged files hit the cache.
    rollout(
        &lab.home.join(".local/share/another/codex/sessions"),
        "02",
        "new",
        1,
        1,
    );
    let second = lab.collect();
    assert_eq!(ids(&second).len(), 5);
    assert_eq!(second["totals"]["input"], 150);
    assert_eq!(second["configuration_fingerprint"], identity);
    let third = lab.collect();
    assert_eq!(third["rows"], second["rows"]);
    let hits: u64 = third["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["cache_hits"].as_u64().unwrap())
        .sum();
    assert_eq!(hits, 5);
    assert_eq!(fs::read_to_string(&lab.config).unwrap(), body);

    // A configured root that stops matching fails instead of shrinking.
    fs::remove_dir_all(lab.outside.join("one/agent/.codex")).unwrap();
    assert_eq!(lab.collect()["error"], "source_missing");
}

#[test]
fn manual_sources_keep_their_roots_and_overlaps_fail() {
    let lab = Lab::new();
    rollout(&lab.home.join(NATIVE), "01", "native", 100, 10);
    rollout(&lab.home.join(WRAPPED), "01", "wrapped", 40, 5);

    // A hand-written source keeps its ID and root; the rule adds only the rest.
    lab.write(json!([
        {"id":"codex-wrapper","adapter":"codex-jsonl","paths":[lab.home.join(WRAPPED)]},
        {"id":"codex","adapter":"codex-auto","paths":[]}
    ]));
    let s = lab.collect();
    assert_eq!(s["complete"], true, "{s}");
    let found = ids(&s);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0], "codex-wrapper");
    assert_eq!(source(&s, "codex-wrapper")["files"], 1);
    assert!(found[1].starts_with("codex."));
    assert_eq!(s["totals"]["input"], 140);

    // Every root claimed manually: still found, so not missing, and no extra source.
    lab.write(json!([
        {"id":"a","adapter":"codex-jsonl","paths":[lab.home.join(WRAPPED)]},
        {"id":"b","adapter":"codex-jsonl","paths":[lab.home.join(NATIVE)]},
        {"id":"codex","adapter":"codex-auto","paths":[]}
    ]));
    let all = lab.collect();
    assert_eq!(ids(&all), vec!["a", "b"]);
    assert_eq!(all["totals"]["input"], 140);

    // A manual root that contains a discovered root would double count.
    lab.write(json!([
        {"id":"wide","adapter":"codex-jsonl","paths":[lab.home.join(".local/share")]},
        {"id":"codex","adapter":"codex-auto","paths":[]}
    ]));
    assert_eq!(lab.collect()["error"], "overlapping_paths");

    // The 0.2.1 special case is gone; it is not silently treated as Codex.
    lab.write(
        json!([{"id":"codex","adapter":"codex-magpie-auto","paths":[lab.home.join(WRAPPED)]}]),
    );
    assert_eq!(lab.collect()["error"], "unsupported_adapter");

    // One rule source per rule.
    lab.write(json!([
        {"id":"codex","adapter":"codex-auto","paths":[]},
        {"id":"codex-2","adapter":"codex-auto","paths":[]}
    ]));
    let dup = lab.collect();
    assert_eq!(dup["error"], "invalid_source_config");
    assert_eq!(dup["source_id"], "codex-2");

    // Extra roots are absolute; the same root listed twice is read once.
    lab.write(json!([{"id":"codex","adapter":"codex-auto","paths":["relative/root"]}]));
    assert_eq!(lab.collect()["error"], "path_must_be_absolute");
    lab.write(json!([{"id":"codex","adapter":"codex-auto","paths":[lab.home.join(NATIVE), lab.home.join(".codex")]}]));
    let same = lab.collect();
    assert_eq!(ids(&same).len(), 2);
    assert_eq!(same["totals"]["input"], 140);
}

#[test]
fn override_directories_and_policy_scope_follow_the_rule_source() {
    let lab = Lab::new();
    // Override homes with arbitrary names outside HOME.
    let codex_home = lab.outside.join("ch");
    let claude_home = lab.outside.join("cc");
    let xdg = lab.outside.join("xdg");
    rollout(&codex_home.join("sessions"), "01", "env", 5, 1);
    claude(&claude_home.join("projects"), "env-claude", 6, 1);
    rollout(&xdg.join("tool/codex/sessions"), "01", "xdg", 7, 1);
    lab.write(json!([
        {"id":"codex","adapter":"codex-auto","paths":[]},
        {"id":"claude","adapter":"claude-auto","paths":[]}
    ]));
    // Nothing installed: each rule source is reported empty, not as a failure
    // and not dropped from the snapshot.
    let without = lab.collect();
    assert_eq!(without["complete"], true, "{without}");
    assert_eq!(without["coverage_complete"], true);
    assert_eq!(ids(&without), ["codex", "claude"]);
    assert!(without["sources"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["status"] == "empty" && s["files"] == 0));
    assert_eq!(without["totals"]["input"], 0);
    let env: &[(&str, &Path)] = &[
        ("CODEX_HOME", &codex_home),
        ("CLAUDE_CONFIG_DIR", &claude_home),
        ("XDG_DATA_HOME", &xdg),
    ];
    let s = lab.collect_env(env);
    assert_eq!(s["complete"], true, "{s}");
    assert_eq!(ids(&s).len(), 3);
    assert_eq!(s["totals"]["input"], 18);

    // A passthrough scope naming the rule source applies to all its roots.
    let body = json!({"schema_version":1,"host_id":"fixture","sources":[
        {"id":"codex","adapter":"codex-auto","paths":[]},
        {"id":"claude","adapter":"claude-auto","paths":[]}
    ],"model_name_policy":{"mode":"passthrough","sources":{"codex":[]}}});
    fs::write(&lab.config, body.to_string()).unwrap();
    let scoped = lab.collect_env(env);
    assert_eq!(scoped["complete"], true, "{scoped}");
    for row in scoped["rows"].as_array().unwrap() {
        let expected = if row["agent"] == "codex" {
            "synthetic-model"
        } else {
            "unknown"
        };
        assert_eq!(row["model"], expected, "{row}");
    }
}

#[test]
fn unused_rule_source_is_empty_next_to_other_sources_and_keeps_its_policy() {
    let lab = Lab::new();
    // Only Claude Code has been used on this host.
    claude(&lab.home.join(".claude/projects"), "claude-1", 7, 3);
    let body = json!({"schema_version":1,"host_id":"fixture","sources":[
        {"id":"codex","adapter":"codex-auto","paths":[]},
        {"id":"claude","adapter":"claude-auto","paths":[]}
    ],"model_name_policy":{"mode":"passthrough","sources":{"codex":[]}}});
    fs::write(&lab.config, body.to_string()).unwrap();
    let s = lab.collect();
    assert_eq!(s["complete"], true, "{s}");
    let sources = s["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0]["source_id"], "codex");
    assert_eq!(sources[0]["status"], "empty");
    assert!(sources[1]["source_id"]
        .as_str()
        .unwrap()
        .starts_with("claude."));
    assert_eq!(s["totals"]["input"], 7);

    // Once a Codex root appears it replaces the empty entry.
    rollout(&lab.home.join(NATIVE), "01", "native", 100, 10);
    let later = lab.collect();
    assert_eq!(later["complete"], true, "{later}");
    assert!(ids(&later).iter().all(|id| id.contains('.')));
    assert_eq!(later["totals"]["input"], 107);
}
