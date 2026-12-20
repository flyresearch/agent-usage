mod support;
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Lab(tempfile::TempDir);
impl Lab {
    fn new() -> Self {
        let lab = Self(tempfile::tempdir().unwrap());
        fs::create_dir(lab.path("logs")).unwrap();
        lab.config("fixture");
        lab.write(4);
        lab
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn config(&self, id: &str) {
        fs::write(
            self.path("config"),
            json!({"schema_version":1,"host_id":id,
        "sources":[{"id":"pi","adapter":"pi-jsonl","paths":[self.path("logs")]}]})
            .to_string(),
        )
        .unwrap();
    }
    fn write(&self, input: u64) {
        let row = json!({"type":"message","id":"sensitive-id","timestamp":"2026-01-01T00:00:00Z","message":{"role":"assistant","model":"m","usage":{"input":input,"output":1},"content":"sensitive-content"}});
        fs::write(self.path("logs/one.jsonl"), format!("{row}\n")).unwrap();
    }
    fn worker(&self, ms: u32) -> Command {
        let mut c = Command::new(support::binary());
        c.current_dir(self.0.path()).args([
            "collect",
            "--config",
            "config",
            "--cache",
            "cache",
            "--shared-ms",
            &ms.to_string(),
        ]);
        c
    }
    fn center(&self, i: usize) -> Command {
        let dir = self.path(&format!("center-{i}"));
        fs::create_dir_all(&dir).unwrap();
        let cfg = json!({"schema_version":1,"timeout_seconds":20,"hosts":[{"host_id":"fixture","transport":{"kind":"local","executable":support::binary(),"config":self.path("config"),"cache":self.path("cache")}}]});
        fs::write(dir.join("fleet"), cfg.to_string()).unwrap();
        let mut cmd = Command::new(support::binary());
        cmd.current_dir(dir)
            .args(["fleet-sync", "--config", "fleet", "--store", "store"]);
        cmd
    }
    fn slot(&self) -> Option<PathBuf> {
        fs::read_dir(self.0.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|x| x == "flight"))
    }
    fn lock(&self) -> File {
        let f = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path(".agent-usage.lock"))
            .unwrap();
        f.try_lock().unwrap();
        f
    }
}

fn read(c: &mut Command) -> Value {
    let r = c.output().unwrap();
    assert!(
        r.status.success(),
        "{:?}",
        String::from_utf8_lossy(&r.stderr)
    );
    serde_json::from_slice(&r.stdout).unwrap()
}
fn error(c: &mut Command) -> Value {
    let r = c.output().unwrap();
    assert!(!r.status.success());
    serde_json::from_slice(&r.stdout).unwrap()
}

#[test]
fn independent_centers_share_one_scan() {
    for count in [3, 10, 30] {
        let lab = Lab::new();
        let barrier = std::sync::Barrier::new(count);
        let results = thread::scope(|scope| {
            let workers = (0..count)
                .map(|i| {
                    let mut cmd = lab.center(i);
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        read(&mut cmd)
                    })
                })
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        let mut scans = 0;
        let mut generated = std::collections::BTreeSet::new();
        for report in results {
            assert_eq!(report["complete"], true);
            let host = &report["hosts"][0];
            assert_eq!(host["state"], "fresh");
            let s = &host["snapshot"];
            assert_eq!(s["totals"]["input"], 4);
            generated.insert(s["generated_at"].as_str().unwrap().to_owned());
            scans += usize::from(s.get("reuse_age_ms").is_none());
        }
        assert_eq!(scans, 1);
        assert_eq!(generated.len(), 1);
        eprintln!("{count} centers: {scans} scan, {} reuses", count - scans);
    }
}

#[test]
fn force_failure_keeps_last_good_and_never_reuses_pre_failure_success() {
    let lab = Lab::new();
    let a = read(&mut lab.center(0));
    lab.write(12);
    let b = read(&mut lab.center(1));
    assert_eq!(
        a["hosts"][0]["snapshot"]["generated_at"],
        b["hosts"][0]["snapshot"]["generated_at"]
    );
    assert_eq!(b["totals"]["input"], 4);
    let fresh = read(lab.center(0).arg("--force"));
    assert_eq!(fresh["totals"]["input"], 12);
    fs::write(lab.path("logs/one.jsonl"), "broken\n").unwrap();
    for forced in [true, false] {
        let mut cmd = lab.center(0);
        if forced {
            cmd.arg("--force");
        }
        let failed = read(&mut cmd);
        assert_eq!(failed["complete"], false);
        assert_eq!(failed["hosts"][0]["state"], "stale");
        assert_eq!(failed["hosts"][0]["failed_source_id"], "pi");
        assert_eq!(failed["totals"]["input"], 12);
    }
    lab.write(42);
    assert_eq!(read(&mut lab.center(0))["totals"]["input"], 42);
}

#[test]
fn corrupt_result_config_switch_and_private_fields() {
    let lab = Lab::new();
    read(&mut lab.worker(2000));
    let slot = lab.slot().unwrap();
    let data = fs::read_to_string(&slot).unwrap();
    assert!(!data.contains("sensitive-") && !data.contains("logs/"));
    let mut value: Value = serde_json::from_str(&data).unwrap();
    value["result"]["Ready"]["totals"]["input"] = json!(100);
    fs::write(&slot, value.to_string()).unwrap();
    lab.write(25);
    assert_eq!(read(&mut lab.worker(2000))["totals"]["input"], 25);
    lab.config("other");
    let s = read(&mut lab.worker(2000));
    assert!(s.get("reuse_age_ms").is_none());
    assert_eq!(s["host_id"], "other");
    fs::write(&slot, "{").unwrap();
    assert!(read(&mut lab.worker(2000)).get("reuse_age_ms").is_none());
}

#[test]
fn deadline_does_not_publish_or_remove_the_lock() {
    let lab = Lab::new();
    let lock = lab.lock();
    let start = Instant::now();
    assert_eq!(error(&mut lab.worker(150))["error"], "collection_timeout");
    assert!(start.elapsed() >= Duration::from_millis(140));
    assert!(lab.slot().is_none());
    drop(lock);
    assert_eq!(read(&mut lab.worker(2000))["totals"]["input"], 4);
}

#[test]
fn new_automatic_root_disables_reuse() {
    let lab = Lab::new();
    let home = lab.path("home");
    let a = home.join(".pi/agent/sessions");
    let b = home.join(".pi/free-agent/sessions");
    fs::create_dir_all(&a).unwrap();
    fs::copy(lab.path("logs/one.jsonl"), a.join("a.jsonl")).unwrap();
    fs::write(lab.path("config"),json!({"schema_version":1,"host_id":"fixture","sources":[{"id":"pi","adapter":"pi-auto","paths":[]}]}).to_string()).unwrap();
    let run = || {
        read(
            lab.worker(2000)
                .env("HOME", &home)
                .env_remove("PI_CODING_AGENT_DIR")
                .env_remove("PI_CODING_AGENT_SESSION_DIR"),
        )
    };
    assert_eq!(run()["sources"][0]["files"], 1);
    fs::create_dir_all(&b).unwrap();
    fs::copy(lab.path("logs/one.jsonl"), b.join("copy.jsonl")).unwrap();
    let updated = run();
    assert_eq!(updated["sources"][0]["files"], 2);
    assert!(updated.get("reuse_age_ms").is_none());
}

#[test]
fn killed_writer_releases_locks_and_waiter_takes_over() {
    let lab = Lab::new();
    let many = lab.path("logs/many.jsonl");
    fs::write(
        &many,
        "{\"type\":\"session\",\"id\":\"x\"}\n".repeat(200_000),
    )
    .unwrap();
    let mut leader = lab.worker(15000).stdout(Stdio::null()).spawn().unwrap();
    let start = Instant::now();
    while lab.slot().is_none() {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(2));
    }
    let waiting = lab.worker(15000).stdout(Stdio::piped()).spawn().unwrap();
    leader.kill().unwrap();
    leader.wait().unwrap();
    let r = waiting.wait_with_output().unwrap();
    assert!(r.status.success());
    let s: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(s["totals"]["input"], 4);
    assert!(s.get("reuse_age_ms").is_none());
}

#[test]
fn stale_and_future_snapshots_do_not_renew_their_own_ttl() {
    let lab = Lab::new();
    read(&mut lab.worker(2000));
    let slot = lab.slot().unwrap();
    for seconds in [-16, 60] {
        let mut entry: Value = serde_json::from_slice(&fs::read(&slot).unwrap()).unwrap();
        let mut snap: agent_usage::Snapshot =
            serde_json::from_value(entry["result"]["Ready"].take()).unwrap();
        snap.generated_at = (chrono::Utc::now() + chrono::Duration::seconds(seconds)).to_rfc3339();
        #[derive(serde::Serialize)]
        enum Saved<'a> {
            Ready(&'a agent_usage::Snapshot),
        }
        let result = Saved::Ready(&snap);
        entry["digest"] = json!(agent_usage::hash(
            &serde_json::to_vec(&(&entry["binding"], &result)).unwrap()
        ));
        entry["result"] = json!(result);
        fs::write(&slot, entry.to_string()).unwrap();
        assert!(read(&mut lab.worker(2000)).get("reuse_age_ms").is_none());
    }
}

#[test]
fn concurrent_manual_requests_join_a_live_scan() {
    let lab = Lab::new();
    fs::write(
        lab.path("logs/many.jsonl"),
        "{\"type\":\"session\",\"id\":\"x\"}\n".repeat(300_000),
    )
    .unwrap();
    let first = lab
        .worker(15000)
        .arg("--force")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while lab.slot().is_none() {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(2));
    }
    let second = read(lab.worker(15000).arg("--force"));
    let a: Value = serde_json::from_slice(&first.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(a["generated_at"], second["generated_at"]);
    assert!(second["reuse_age_ms"].is_u64());
}

#[test]
fn cacheless_workers_do_not_create_shared_state() {
    let lab = Lab::new();
    let mut cmd = Command::new(support::binary());
    cmd.current_dir(lab.0.path())
        .args(["collect", "--config", "config", "--shared-ms", "1000"]);
    assert_eq!(read(&mut cmd)["totals"]["input"], 4);
    lab.write(7);
    assert_eq!(read(&mut cmd)["totals"]["input"], 7);
    assert!(lab.slot().is_none());
}

#[test]
fn config_replaced_mid_scan_cannot_publish_a_reusable_snapshot() {
    let lab = Lab::new();
    let many = lab.path("logs/many.jsonl");
    fs::write(
        &many,
        "{\"type\":\"session\",\"id\":\"x\"}\n".repeat(300_000),
    )
    .unwrap();
    let leader = lab
        .worker(15000)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while lab.slot().is_none() {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(2));
    }
    lab.config("replacement");
    let result = leader.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["error"],
        "configuration_changed"
    );
    fs::remove_file(many).unwrap();
    let s = read(&mut lab.worker(2000));
    assert_eq!(s["host_id"], "replacement");
    assert!(s.get("reuse_age_ms").is_none());
}
