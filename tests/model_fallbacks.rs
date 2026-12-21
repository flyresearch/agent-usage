use agent_usage::*;
use serde_json::{json, Value};
use std::fs;

const DAY: i64 = 86_400;
// 2026-01-02 in the collector's reporting day.
const START: i64 = 1_767_283_200;

fn status(id: &str, time: Option<i64>, model: Option<&str>) -> Value {
    let mut payload = json!({"message_id":id,"token_usage":{"input_other":5,"output":2}});
    if let Some(m) = model {
        payload["model"] = json!(m);
    }
    let mut v = json!({"message":{"type":"StatusUpdate","payload":payload}});
    if let Some(t) = time {
        v["timestamp"] = json!(t);
    }
    v
}
fn config(dir: &std::path::Path, fallbacks: Value) -> Config {
    serde_json::from_value(json!({"schema_version":1,"host_id":"fixture",
        "sources":[{"id":"kimi","adapter":"kimi-jsonl","paths":[dir]}],
        "model_fallbacks":fallbacks}))
    .unwrap()
}

#[test]
fn dated_fallback_names_only_records_without_a_logged_model() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("logs");
    let dir = root.join("sessions/group/session");
    fs::create_dir_all(&dir).unwrap();
    let rows = [
        status("early", Some(START), None),
        status("boundary", Some(START + 3 * DAY), None),
        status("late", Some(START + 9 * DAY), None),
        status("logged", Some(START + 9 * DAY), Some("logged-model")),
        status("untimed", None, None),
    ];
    fs::write(
        dir.join("wire.jsonl"),
        rows.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )
    .unwrap();
    let ranges = json!({"kimi":[{"until":"2026-01-05","model":"model-a"},{"from":"2026-01-05","model":"model-b"}]});
    let cfg = config(&root, ranges);
    let cache = t.path().join("cache.json");
    let cold = collect(&cfg, Some(&cache)).unwrap();
    let warm = collect(&cfg, Some(&cache)).unwrap();
    assert_eq!(
        serde_json::to_value(&cold.rows).unwrap(),
        serde_json::to_value(&warm.rows).unwrap()
    );
    let mut seen: Vec<(Option<String>, String)> = cold
        .rows
        .iter()
        .map(|r| (r.day.clone(), r.model.clone()))
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            (None, "unknown".to_string()),
            (Some("2026-01-02".into()), "model-a".into()),
            (Some("2026-01-05".into()), "model-b".into()),
            (Some("2026-01-11".into()), "logged-model".into()),
            (Some("2026-01-11".into()), "model-b".into()),
        ]
    );
    // Only the record without a day is still an unknown model.
    for s in [&cold, &warm] {
        assert_eq!(s.sources[0].coverage.unknown_model_records, 1);
        assert_eq!(s.sources[0].coverage.usage_records, 5);
    }
    // Without the setting the same logs report every missing name as unknown.
    let plain = collect(&config(&root, json!({})), None).unwrap();
    assert_eq!(plain.sources[0].coverage.unknown_model_records, 4);
    assert_eq!(plain.totals, cold.totals);
}

#[test]
fn fallback_ranges_are_validated_and_absent_setting_is_not_serialized() {
    let t = tempfile::tempdir().unwrap();
    for bad in [
        json!({"other":[{"model":"m"}]}),
        json!({"kimi":[]}),
        json!({"kimi":[{"from":"2026-1-5","model":"m"}]}),
        json!({"kimi":[{"from":"2026-02-30","model":"m"}]}),
        json!({"kimi":[{"from":"2026-01-05","until":"2026-01-05","model":"m"}]}),
        json!({"kimi":[{"until":"2026-01-06","model":"a"},{"from":"2026-01-05","model":"b"}]}),
        json!({"kimi":[{"model":"a"},{"from":"2026-01-05","model":"b"}]}),
        json!({"kimi":[{"model":"unknown"}]}),
        json!({"kimi":[{"model":"has space"}]}),
    ] {
        assert_eq!(
            collect(&config(t.path(), bad.clone()), None).unwrap_err().0,
            "invalid_config",
            "{bad}"
        );
    }
    let cfg = config(t.path(), json!({}));
    assert!(serde_json::to_value(&cfg)
        .unwrap()
        .get("model_fallbacks")
        .is_none());
    assert!(serde_json::from_value::<Config>(
        json!({"schema_version":1,"host_id":"h","sources":[],
        "model_fallbacks":{"kimi":[{"model":"m","since":"2026-01-01"}]}})
    )
    .is_err());
}
