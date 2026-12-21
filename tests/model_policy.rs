use agent_usage::*;
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs};

fn fixture(name: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"event_msg","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"token_count","model":name,"info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":40,"output_tokens":10}}}})
    )
}
fn cfg(a: &std::path::Path, b: &std::path::Path) -> Config {
    Config {
        model_fallbacks: Default::default(),
        schema_version: 1,
        host_id: "host".into(),
        sources: vec![
            Source {
                id: "a".into(),
                adapter: "codex-jsonl".into(),
                paths: vec![a.into()],
            },
            Source {
                id: "b".into(),
                adapter: "codex-jsonl".into(),
                paths: vec![b.into()],
            },
        ],
        model_aliases: BTreeMap::new(),
        model_name_policy: Some(ModelNamePolicy {
            strip_prefixes: vec![],
            mode: "passthrough".into(),
            sources: BTreeMap::from([("a".into(), vec![])]),
        }),
    }
}
#[test]
fn actual_collector_source_isolation_cache_and_alias() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let fa = a.join("one.jsonl");
    let fb = b.join("two.jsonl");
    fs::write(&fa, fixture("gpt-6.1-terra")).unwrap();
    fs::write(&fb, fixture("gpt-6.1-terra")).unwrap();
    let mut c = cfg(&a, &b);
    let cache = t.path().join("cache.json");
    let cold = collect(&c, Some(&cache)).unwrap();
    let warm = collect(&c, Some(&cache)).unwrap();
    assert_eq!(
        cold.rows.iter().find(|r| r.source_id == "a").unwrap().model,
        "gpt-6.1-terra"
    );
    assert_eq!(
        cold.rows.iter().find(|r| r.source_id == "b").unwrap().model,
        "unknown"
    );
    assert_eq!(
        serde_json::to_value(&cold.rows).unwrap(),
        serde_json::to_value(&warm.rows).unwrap()
    );
    assert_eq!(warm.sources.iter().map(|s| s.cache_hits).sum::<u64>(), 2);
    let mut v: Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
    let key = v["files"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, v)| v["parsed"]["records"][0]["model"] == "unknown")
        .unwrap()
        .0
        .clone();
    v["files"][&key]["parsed"]["records"][0]["model"] = json!("gpt-6.1-terra");
    fs::write(&cache, serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(
        collect(&c, Some(&cache)).unwrap_err().0,
        "invalid_cache_projection"
    );
    c.model_aliases
        .insert("gpt-6.1-terra".into(), "mapped".into());
    let aliased = collect(&c, Some(&cache)).unwrap();
    assert!(aliased.rows.iter().all(|r| r.model == "mapped"));
}
#[test]
fn rule_boundaries_and_invalid_policy() {
    let c = cfg(std::path::Path::new("/a"), std::path::Path::new("/b"));
    let r = c.resolver("a");
    for name in [
        "gpt-6.1-terra",
        "gpt-private",
        "gpt-",
        "gpt-6/slash",
        "Gpt-6",
        "newvendor/name:free",
    ] {
        assert!(r.automatic(name));
    }
    assert!(!r.automatic("unknown"));
    assert!(c.validate_policy().is_ok());
    for policy in [
        json!({"mode":"explicit","sources":{"a":[]}}),
        json!({"mode":"passthrough","sources":{"missing":[]}}),
        json!({"mode":"passthrough","sources":{"a":["gpt-"]}}),
        json!({"mode":"unknown_mode","sources":{}}),
    ] {
        let mut value = serde_json::to_value(&c).unwrap();
        value["model_name_policy"] = policy;
        let parsed: Config = serde_json::from_value(value).unwrap();
        assert!(parsed.validate_policy().is_err());
    }
    let base = r#"{"schema_version":1,"host_id":"x","sources":[],"model_aliases":{},"model_name_policy":null}"#;
    assert!(serde_json::from_str::<Config>(base).is_err());
    let dup = r#"{"schema_version":1,"host_id":"x","sources":[],"model_name_policy":{"mode":"pattern","sources":{"a":["gpt-"],"a":["gpt-"]}}}"#;
    assert!(serde_json::from_str::<Config>(dup).is_err());
}
#[test]
fn legacy_config_serialization_and_fingerprint_are_stable() {
    let original = r#"{"schema_version":1,"host_id":"host","sources":[{"id":"a","adapter":"codex-jsonl","paths":["/fixture"]}],"model_aliases":{"raw":"label"}}"#;
    let c: Config = serde_json::from_str(original).unwrap();
    assert_eq!(serde_json::to_string(&c).unwrap(), original);
    assert_eq!(
        hash(serde_json::to_string(&c).unwrap().as_bytes()),
        "9a3e81bc7c14b2344b27d829f87f03c366f2ac37dd8c09d444c90572b45e2891"
    );
}
#[test]
fn default_passthrough_and_explicit_mode_work() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(a.join("qwen.jsonl"), fixture("qwen4-35b-a3b")).unwrap();
    fs::write(
        b.join("gguf.jsonl"),
        fixture("unsloth/Qwen4-35B-A3B-GGUF:UD-Q4_K_M"),
    )
    .unwrap();
    fs::write(b.join("bad.jsonl"), fixture("unmapped/model:v1")).unwrap();
    let mut c = cfg(&a, &b);
    c.model_name_policy = None;
    c.model_aliases.insert(
        "unsloth/Qwen4-35B-A3B-GGUF:UD-Q4_K_M".into(),
        "qwen4-35b-a3b-direct".into(),
    );
    let cache = t.path().join("cache.json");
    let snap = collect(&c, Some(&cache)).unwrap();
    let models: BTreeMap<_, _> = snap
        .rows
        .iter()
        .map(|r| (r.model.clone(), r.source_id.clone()))
        .collect();
    assert_eq!(models.get("qwen4-35b-a3b").map(String::as_str), Some("a"));
    assert_eq!(
        models.get("qwen4-35b-a3b-direct").map(String::as_str),
        Some("b")
    );
    assert_eq!(
        models.get("unmapped/model:v1").map(String::as_str),
        Some("b")
    );

    c.model_name_policy = Some(ModelNamePolicy {
        strip_prefixes: vec![],
        mode: "explicit".into(),
        sources: BTreeMap::new(),
    });
    assert!(c.validate_policy().is_ok());
    let explicit = collect(&c, Some(&cache)).unwrap();
    assert!(explicit
        .rows
        .iter()
        .any(|r| r.source_id == "a" && r.model == "unknown"));

    c.model_name_policy = Some(ModelNamePolicy {
        strip_prefixes: vec![],
        mode: "passthrough".into(),
        sources: BTreeMap::from([("a".into(), Vec::new())]),
    });
    assert!(c.validate_policy().is_ok());
    let scoped = collect(&c, Some(&cache)).unwrap();
    assert!(scoped
        .rows
        .iter()
        .any(|r| r.source_id == "a" && r.model == "qwen4-35b-a3b"));
}

#[test]
fn model_ids_preserve_namespaces_tags_and_long_names_without_widening_labels() {
    let aliases = BTreeMap::new();
    let resolver = ModelResolver::default_for(&aliases);
    for name in [
        "openrouter/free",
        "gemma4:12b-it-qat",
        "vendor/family-model:free",
        "vendor/team/name:tag",
        "variant+large",
        &"a".repeat(192),
    ] {
        assert_eq!(resolver.get(name), Some(name));
        assert!(!label(name));
    }
    for bad in [
        "https://example.org",
        "/home/someone",
        "model/../name",
        "../private",
        "a//b",
        "a:b/",
        "user@example.org",
        "a:b?key=foo",
        "a b",
        "model\nnext",
        "c:/file",
        &"a".repeat(193),
    ] {
        assert_eq!(resolver.get(bad), None);
    }
}

#[test]
fn retired_pattern_is_ignored_for_all_sources_and_never_saved_again() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(a.join("test.jsonl"), fixture("unlisted/model:free")).unwrap();
    fs::write(b.join("test.jsonl"), fixture("newfamily:latest")).unwrap();
    let mut cfg = cfg(&a, &b);
    cfg.model_name_policy = None;
    let plain = serde_json::to_value(&cfg).unwrap();
    let mut old = plain.clone();
    old["model_name_policy"] =
        json!({"mode":"pattern","sources":{"a":["gpt-"],"deleted":["stale-"]}});
    let mut direct = cfg.clone();
    direct.model_name_policy =
        Some(serde_json::from_value(old["model_name_policy"].clone()).unwrap());
    assert_eq!(serde_json::to_value(&direct).unwrap(), plain);
    assert!(direct.resolver("b").automatic("any/model:latest"));
    let mut migrated: Config = serde_json::from_value(old).unwrap();
    assert_eq!(serde_json::to_value(&migrated).unwrap(), plain);
    let cache = dir.path().join("cache");
    let mut previous = collect(&cfg, Some(&cache)).unwrap();
    let mut stale: Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
    stale["version"] = json!("r24");
    for file in stale["files"].as_object_mut().unwrap().values_mut() {
        file["parsed"]["records"][0]["model"] = json!("unknown");
    }
    fs::write(&cache, serde_json::to_vec(&stale).unwrap()).unwrap();
    for hits in [0, 1] {
        let s = collect(&migrated, Some(&cache)).unwrap();
        assert_eq!(
            s.configuration_fingerprint,
            previous.configuration_fingerprint
        );
        assert!(s
            .sources
            .iter()
            .all(|source| source.cache_hits == hits && source.coverage.unknown_model_records == 0));
        assert_eq!(s.rows[0].model, "unlisted/model:free");
        assert_eq!(s.rows[1].model, "newfamily:latest");
        previous = s;
    }
    migrated
        .model_aliases
        .insert("newfamily:latest".into(), "display".into());
    assert_eq!(
        collect(&migrated, Some(&cache)).unwrap().rows[1].model,
        "display"
    );
}

#[test]
fn provider_prefixes_are_opt_in_scoped_and_single_pass() {
    let mut config = cfg("a".as_ref(), "b".as_ref());
    assert_eq!(config.resolver("a").get("codex/new"), Some("codex/new"));
    config.model_name_policy.as_mut().unwrap().strip_prefixes = vec![
        "codex/".into(),
        "deepseek/".into(),
        "openrouter-free/".into(),
    ];
    config
        .model_aliases
        .insert("codex/private".into(), "override".into());
    config
        .model_aliases
        .insert("private".into(), "redacted".into());
    config.validate_policy().unwrap();
    let resolver = config.resolver("a");
    for (raw, expected) in [
        ("codex/private", "override"),
        ("deepseek/private", "redacted"),
        ("deepseek/deepseek-flash", "deepseek-flash"),
        (
            "openrouter-free/cohere/north-mini-code:free",
            "cohere/north-mini-code:free",
        ),
        ("codex/deepseek/flash", "deepseek/flash"),
    ] {
        assert_eq!(resolver.get(raw), Some(expected));
    }
    for raw in [
        "openrouter/free",
        "nvidia/nemotron-3-super-120b-a12b:free",
        "Codex/new",
        "codex-extra/new",
        "other/codex/new",
    ] {
        assert_eq!(resolver.get(raw), Some(raw));
    }
    for raw in [
        "codex/",
        "codex//new",
        "codex/../new",
        "codex/unknown",
        "codex/invalid name",
        &format!("codex/{}", "x".repeat(187)),
    ] {
        assert_eq!(resolver.get(raw), None);
    }
    assert_eq!(config.resolver("b").get("codex/new"), None);
    assert_eq!(config.resolver("b").get("deepseek/private"), None);
    assert_eq!(config.resolver("b").get("codex/private"), Some("override"));
}

#[test]
fn invalid_prefix_policies_fail_closed() {
    let mut config = cfg("a".as_ref(), "b".as_ref());
    for prefixes in [
        vec![""],
        vec!["/"],
        vec!["codex"],
        vec!["../"],
        vec!["a/b/"],
        vec!["foo:bar/"],
        vec!["bad name/"],
        vec!["a/", "a/"],
    ] {
        config.model_name_policy.as_mut().unwrap().strip_prefixes =
            prefixes.into_iter().map(String::from).collect();
        assert_eq!(config.validate_policy().unwrap_err().0, "invalid_config");
    }
    config.model_name_policy = Some(
        serde_json::from_value(json!({
            "mode":"explicit", "strip_prefixes":["codex/"]
        }))
        .unwrap(),
    );
    assert_eq!(config.validate_policy().unwrap_err().0, "invalid_config");
    config.model_name_policy = None;
    config
        .model_aliases
        .insert("raw".into(), "vendor/model".into());
    assert_eq!(config.validate_policy().unwrap_err().0, "invalid_config");
}

#[test]
fn prefix_changes_invalidate_cache_and_merge_report_across_sources() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::write(a.join("one.jsonl"), fixture("codex/gpt-6.3-astra")).unwrap();
    fs::write(b.join("two.jsonl"), fixture("gpt-6.3-astra")).unwrap();
    fs::write(b.join("three.jsonl"), fixture("codex/gpt-6.3-astra")).unwrap();
    let cache = dir.path().join("cache");
    let mut config = cfg(&a, &b);
    let policy = config.model_name_policy.as_mut().unwrap();
    policy.sources.clear();
    let before = collect(&config, Some(&cache)).unwrap();
    assert_eq!(before.rows.len(), 3);
    config
        .model_name_policy
        .as_mut()
        .unwrap()
        .strip_prefixes
        .push("codex/".into());
    for hits in [0, 3] {
        let snap = collect(&config, Some(&cache)).unwrap();
        assert_ne!(
            snap.configuration_fingerprint,
            before.configuration_fingerprint
        );
        assert_eq!(snap.sources.iter().map(|s| s.cache_hits).sum::<u64>(), hits);
        assert_eq!(snap.totals, before.totals);
        assert_eq!(snap.rows.len(), 2);
        assert!(snap.rows.iter().all(|r| r.model == "gpt-6.3-astra"));
        let report = output::summary(&snap).unwrap();
        assert_eq!(report["by_model"]["gpt-6.3-astra"]["total_tokens"], 330);
        assert!(!serde_json::to_string(&snap).unwrap().contains("codex/"));
    }
    let bytes = fs::read(&cache).unwrap();
    let mut value: Value = serde_json::from_slice(&bytes).unwrap();
    let record = value["files"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .map(|file| &mut file["parsed"]["records"][0])
        .find(|r| r["model_key"] == hash(b"codex/gpt-6.3-astra"))
        .unwrap();
    record["model"] = json!("unrelated");
    fs::write(&cache, serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(
        collect(&config, Some(&cache)).unwrap_err().0,
        "invalid_cache_projection"
    );
}

#[test]
fn unknown_alias_counts_as_redacted_even_with_dated_fallback() {
    let t = tempfile::tempdir().unwrap();
    let logs = t.path().join("logs");
    fs::create_dir(&logs).unwrap();
    for (i, name) in ["x", "gateway/x", "gateway/other", "gateway/unknown"]
        .iter()
        .enumerate()
    {
        fs::write(logs.join(format!("{i}.jsonl")), fixture(name)).unwrap();
    }
    let mut config: Config = serde_json::from_value(json!({
        "schema_version":1,"host_id":"fixture",
        "sources":[{"id":"a","adapter":"codex-jsonl","paths":[logs]}],
        "model_name_policy":{"mode":"passthrough","strip_prefixes":["gateway/"]},
        "model_aliases":{"x":"unknown","gateway/other":"unknown","other":"public"}
    }))
    .unwrap();
    let cache = t.path().join("cache");
    for fallback in [false, true] {
        if fallback {
            config.model_fallbacks =
                serde_json::from_value(json!({"a":[{"model":"dated"}]})).unwrap();
        }
        for hits in [0, 4] {
            let snap = collect(&config, Some(&cache)).unwrap();
            let unknown = if fallback { 3 } else { 4 };
            assert_eq!(snap.sources[0].cache_hits, hits);
            assert_eq!(snap.sources[0].coverage.unknown_model_records, unknown);
            assert!(!snap.coverage_complete);
            let report = output::summary(&snap).unwrap();
            assert_eq!(report["by_model"]["unknown"]["total_tokens"], 110 * unknown);
            if fallback {
                assert_eq!(report["by_model"]["dated"]["total_tokens"], 110);
            }
        }
    }
}

#[test]
fn cache_alias_requires_the_matching_raw_key_and_source_policy() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let mut config = cfg(&a, &b);
    config.model_name_policy.as_mut().unwrap().strip_prefixes = vec!["gateway/".into()];
    config.model_aliases = serde_json::from_value(
        json!({"x":"mapped","other":"second","gateway/y":"direct","y":"mapped"}),
    )
    .unwrap();
    for (i, raw) in ["x", "gateway/x", "gateway/y", "mapped", "gateway/mapped"]
        .iter()
        .enumerate()
    {
        fs::write(a.join(format!("{i}.jsonl")), fixture(raw)).unwrap();
    }
    fs::write(b.join("b.jsonl"), fixture("gateway/x")).unwrap();
    let cache = t.path().join("cache");
    for hits in [0, 6] {
        let snapshot = collect(&config, Some(&cache)).unwrap();
        assert_eq!(
            snapshot.sources.iter().map(|s| s.cache_hits).sum::<u64>(),
            hits
        );
        assert!(snapshot
            .rows
            .iter()
            .any(|r| r.source_id == "b" && r.model == "unknown"));
    }
    let original: Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
    let mut bad_key = original.clone();
    let record = bad_key["files"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .map(|file| &mut file["parsed"]["records"][0])
        .find(|r| r["model"] == "direct")
        .unwrap();
    record["model_key"] = json!(hash(b"other"));
    fs::write(&cache, serde_json::to_vec(&bad_key).unwrap()).unwrap();
    assert_eq!(
        collect(&config, Some(&cache)).unwrap_err().0,
        "invalid_cache_projection"
    );
    for (file, entry) in original["files"].as_object().unwrap() {
        let mut bad = original.clone();
        let name = &entry["parsed"]["records"][0]["model"];
        bad["files"][file]["parsed"]["records"][0]["model"] = if name == "mapped" {
            json!("second")
        } else {
            json!("mapped")
        };
        fs::write(&cache, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert_eq!(
            collect(&config, Some(&cache)).unwrap_err().0,
            "invalid_cache_projection"
        );
    }
}
