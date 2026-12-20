//! Source-local coalescing for Fleet workers. Never share raw logs or parser caches.
use agent_usage::{
    collector::CollectionPlan, fleet, hash, locking::CollectionLocks, output, Config, Error,
    Result, Snapshot, PARSER_VERSION,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
struct Entry {
    binding: String,
    digest: String,
    result: Outcome,
}
#[derive(Serialize, Deserialize)]
enum Outcome {
    Ready(Box<Snapshot>),
    Failed {
        at: DateTime<Utc>,
        code: String,
        source: Option<String>,
    },
    Running,
}

struct Slot {
    path: PathBuf,
    binding: String,
}

fn fingerprint(value: &impl Serialize) -> Result<String> {
    serde_json::to_vec(value)
        .map(|v| hash(&v))
        .map_err(|_| Error("serialization_failed"))
}

impl Slot {
    fn new(cache: &Path, path: &Path, raw: &Config, resolved: &Config) -> Result<Self> {
        let cache = output::validate_destination(cache, path, None, resolved)?;
        let id = hash(cache.as_os_str().as_encoded_bytes());
        let slot = cache.with_file_name(format!(".agent-usage-{id}.flight"));
        let slot = output::validate_destination(&slot, path, Some(&cache), resolved)?;
        let roots = resolved
            .sources
            .iter()
            .flat_map(|s| &s.paths)
            .map(|p| fs::canonicalize(p).map_err(|_| Error("source_unreadable")))
            .collect::<Result<Vec<_>>>()?;
        let binding = fingerprint(&(
            raw,
            resolved,
            roots,
            env!("CARGO_PKG_VERSION"),
            PARSER_VERSION,
        ))?;
        Ok(Self {
            path: slot,
            binding,
        })
    }
    fn save(&self, result: Outcome) -> Result<Outcome> {
        let digest = fingerprint(&(&self.binding, &result))?;
        let entry = Entry {
            binding: self.binding.clone(),
            digest,
            result,
        };
        output::publish_json(&self.path, &entry)?;
        Ok(entry.result)
    }
    fn read(
        &self,
        plan: &CollectionPlan,
        started: DateTime<Utc>,
        force: bool,
        failed: &mut Option<String>,
    ) -> Result<Option<Snapshot>> {
        let meta = match fs::symlink_metadata(&self.path) {
            Ok(m) if m.is_file() => m,
            Ok(_) => return Err(Error("invalid_cache")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error("cache_read_failed")),
        };
        if meta.len() > 65 * 1024 * 1024 {
            return Ok(None);
        }
        let bytes = fs::read(&self.path).map_err(|_| Error("cache_read_failed"))?;
        let Ok(entry) = serde_json::from_slice::<Entry>(&bytes) else {
            return Ok(None);
        };
        if entry.binding != self.binding
            || fingerprint(&(&entry.binding, &entry.result))? != entry.digest
        {
            return Ok(None);
        }
        let cfg = plan.config();
        let now = Utc::now();
        match entry.result {
            Outcome::Ready(mut s) => {
                let Ok(at) = DateTime::parse_from_rfc3339(&s.generated_at) else {
                    return Ok(None);
                };
                let Ok(elapsed) = now.signed_duration_since(at).to_std() else {
                    return Ok(None);
                };
                if elapsed > Duration::from_millis(fleet::REUSE_MS)
                    || (force && at < started)
                    || s.reuse_age_ms.is_some()
                    || s.host_id != cfg.host_id
                    || s.collector_version != env!("CARGO_PKG_VERSION")
                    || s.parser_version != PARSER_VERSION
                    || s.configuration_fingerprint != plan.fingerprint()
                    || s.sources
                        .iter()
                        .map(|s| &s.source_id)
                        .ne(cfg.sources.iter().map(|s| &s.id))
                    || s.rows.iter().any(|row| {
                        !cfg.sources.iter().any(|src| {
                            src.id == row.source_id
                                && agent_usage::activity::agent(&src.adapter) == row.agent
                                && cfg.resolver(&src.id).permits(&row.model)
                        })
                    })
                    || fleet::validate_snapshot(&s).is_err()
                {
                    return Ok(None);
                }
                s.reuse_age_ms = Some(elapsed.as_millis() as u64);
                Ok(Some(*s))
            }
            Outcome::Failed { at, code, source } if at >= started && at <= now => {
                *failed = source.filter(|id| cfg.sources.iter().any(|s| s.id == *id));
                Err(Error(
                    fleet::failure_code(&code).unwrap_or("collection_failed"),
                ))
            }
            _ => Ok(None),
        }
    }
}

// Never sleep while holding a subset of the directory locks. With no cache
// we can still wait for the writer without creating unrequested disk state.
fn acquire(
    path: &Path,
    cache: Option<&Path>,
    config: &Config,
    wait: Duration,
) -> Result<CollectionLocks> {
    let start = Instant::now();
    let mut delay = 50;
    loop {
        match CollectionLocks::acquire(path, cache, None, config) {
            Err(Error("collection_busy")) => {}
            result => return result,
        }
        let jitter = u64::from(std::process::id()) % delay;
        thread::sleep(
            Duration::from_millis((delay + jitter).min(500))
                .min(wait.saturating_sub(start.elapsed())),
        );
        if start.elapsed() >= wait {
            return Err(Error("collection_timeout"));
        }
        delay = (delay * 2).min(250);
    }
}

pub fn collect(
    path: &Path,
    raw: &Config,
    cache: Option<&Path>,
    wait: Duration,
    force: bool,
    failed: &mut Option<String>,
) -> Result<Snapshot> {
    let started = Utc::now();
    let plan = CollectionPlan::new(raw).map_err(|e| {
        *failed = e.source_id;
        e.error
    })?;
    // Resolve again under the lock and after scanning, including auto-discovered roots.
    let binding = cache
        .map(|cache| Slot::new(cache, path, raw, plan.config()))
        .transpose()?;
    let _locks = acquire(path, cache, plan.config(), wait)?;
    let check = || -> Result<()> {
        super::ensure_config_unchanged(path, raw)?;
        if let (Some(cache), Some(slot)) = (cache, &binding) {
            let current = CollectionPlan::new(raw).map_err(|e| e.error)?;
            if Slot::new(cache, path, raw, current.config())?.binding != slot.binding {
                return Err(Error("configuration_changed"));
            }
        }
        Ok(())
    };
    check()?;
    if let Some(slot) = &binding {
        if let Some(snapshot) = slot.read(&plan, started, force, failed)? {
            check()?;
            return Ok(snapshot);
        }
        // Invalidate before starting, so a forced failure/crash cannot expose
        // an earlier success as the result of this refresh.
        slot.save(Outcome::Running)?;
    }
    let snapshot = match plan.collect(cache) {
        Ok(s) => s,
        Err(e) => {
            *failed = e.source_id;
            if let Some(slot) = binding {
                slot.save(Outcome::Failed {
                    at: Utc::now(),
                    code: e.error.0.into(),
                    source: failed.clone(),
                })?;
            }
            return Err(e.error);
        }
    };
    check()?;
    if let Some(slot) = binding {
        let Outcome::Ready(s) = slot.save(Outcome::Ready(Box::new(snapshot)))? else {
            unreachable!()
        };
        return Ok(*s);
    }
    Ok(snapshot)
}
