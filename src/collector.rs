use crate::{
    parser::{self, Parsed, Record},
    protocol::*,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    ffi::OsStr,
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    len: u64,
    modified: u128,
    identity: String,
}

fn sqlite_companion_path(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn has_sqlite_companions(path: &Path) -> bool {
    ["-wal", "-shm", "-journal"]
        .into_iter()
        .any(|suffix| fs::symlink_metadata(sqlite_companion_path(path, suffix)).is_ok())
}

fn sqlite_quiescent_stamp(path: &Path) -> Result<Option<Stamp>> {
    if has_sqlite_companions(path) {
        return Ok(None);
    }
    let mut base = stamp(path)?;
    let mut f = File::open(path).map_err(|_| Error("source_unreadable"))?;
    let mut header = [0u8; 100];
    let n = f
        .read(&mut header)
        .map_err(|_| Error("source_unreadable"))?;
    if has_sqlite_companions(path) {
        return Ok(None);
    }
    base.identity = format!("sqlite-quiescent:{}:{}", base.identity, hash(&header[..n]));
    Ok(Some(base))
}

#[cfg(windows)]
fn windows_file_id(path: &Path) -> Result<(u32, u32, u32)> {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }
    extern "system" {
        fn GetFileInformationByHandle(
            file: *mut std::ffi::c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }

    let file = File::open(path).map_err(|_| Error("source_unreadable"))?;
    let mut info = ByHandleFileInformation::default();
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err(Error("source_unreadable"));
    }
    Ok((
        info.volume_serial_number,
        info.file_index_high,
        info.file_index_low,
    ))
}

fn stamp(path: &Path) -> Result<Stamp> {
    let m = fs::metadata(path).map_err(|_| Error("metadata_failed"))?;
    let modified = m
        .modified()
        .map_err(|_| Error("metadata_failed"))?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error("invalid_file_time"))?
        .as_nanos();
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}:{}:{}", m.dev(), m.ino(), m.ctime(), m.ctime_nsec())
    };
    #[cfg(not(unix))]
    let identity = format!("{:?}", m.created().ok());
    Ok(Stamp {
        len: m.len(),
        modified,
        identity,
    })
}
#[derive(Serialize, Deserialize)]
struct Cached {
    stamp: Stamp,
    parsed: Parsed,
}
#[derive(Default, Serialize, Deserialize)]
struct Cache {
    version: String,
    fingerprint: String,
    files: BTreeMap<String, Cached>,
}

fn is_jsonl_zst(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("zst"))
        && path
            .file_stem()
            .and_then(|stem| Path::new(stem).extension())
            == Some(OsStr::new("jsonl"))
}

fn is_jsonl_zstd(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("zstd"))
        && path
            .file_stem()
            .and_then(|stem| Path::new(stem).extension())
            == Some(OsStr::new("jsonl"))
}

// DSH directories also hold stores/projections; only its per-session event logs
// are usage sources. Both current `session.v4.jsonl.zstd` and migrated
// `session.jsonl.zstd` (or their uncompressed `session*.jsonl` form) match.
fn is_dsh_log_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    name.starts_with("session") && (name.ends_with(".jsonl") || is_jsonl_zstd(path))
}

fn is_supported_log_file(adapter: &str, path: &Path) -> bool {
    let name = path.file_name().and_then(OsStr::to_str);
    let chat = path.parent().and_then(Path::file_name) == Some(OsStr::new("chats"));
    match adapter {
        "cursor-export" => {
            return matches!(
                path.extension().and_then(OsStr::to_str),
                Some("json" | "csv")
            )
        }
        "kimi-auto" | "kimi-jsonl" => return name == Some("wire.jsonl"),
        "grok-jsonl" => return name == Some("updates.jsonl"),
        "qwen-jsonl" => return chat && path.extension() == Some(OsStr::new("jsonl")),
        "gemini-chats" => {
            return chat
                && matches!(
                    path.extension().and_then(OsStr::to_str),
                    Some("json" | "jsonl")
                )
        }
        _ => (),
    }
    if matches!(adapter, "opencode-json" | "opencode-auto") {
        return path.extension() == Some(OsStr::new("json"));
    }
    if adapter == "dsh-jsonl" {
        return is_dsh_log_file(path);
    }
    if path.extension() == Some(OsStr::new("jsonl")) {
        return true;
    }
    matches!(adapter, "codex-jsonl" | "openclaw-codex-jsonl") && is_jsonl_zst(path)
}

fn validate(config: &Config, active_source: &mut Option<String>) -> Result<Vec<(usize, PathBuf)>> {
    config.validate_policy()?;
    if config.schema_version != 1 {
        return Err(Error("unsupported_config_version"));
    }
    if !label(&config.host_id) || config.sources.is_empty() {
        return Err(Error("invalid_config"));
    }
    let mut ids = BTreeSet::new();
    let mut roots: Vec<(usize, PathBuf)> = Vec::new();
    for (i, s) in config.sources.iter().enumerate() {
        *active_source = label(&s.id).then(|| s.id.clone());
        // Only an automatic source may resolve to no paths (nothing found yet).
        if !label(&s.id)
            || !ids.insert(&s.id)
            || s.paths.is_empty() && !crate::discover::is_auto(&s.adapter)
        {
            return Err(Error("invalid_source_config"));
        }
        if crate::activity::agent(&s.adapter) == "unknown" {
            return Err(Error("unsupported_adapter"));
        }
        for path in &s.paths {
            if !path.is_absolute() {
                return Err(Error("path_must_be_absolute"));
            }
            let p = fs::canonicalize(path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Error("source_missing")
                } else {
                    Error("source_unreadable")
                }
            })?;
            if ["hermes-sqlite", "openclaw-sqlite", "opencode-sqlite"].contains(&s.adapter.as_str())
                && !p.is_file()
            {
                return Err(Error("source_must_be_database_file"));
            }
            if !(p.is_dir()
                || (s.adapter.ends_with("-sqlite") || s.adapter == "opencode-auto") && p.is_file())
            {
                return Err(Error("source_must_be_directory"));
            }
            if roots
                .iter()
                .any(|(_, r)| p.starts_with(r) || r.starts_with(&p))
            {
                return Err(Error("overlapping_paths"));
            }
            roots.push((i, p));
        }
    }
    *active_source = None;
    Ok(roots)
}

/// One-shot, all-or-nothing host collection. Cache contains only allowed usage
/// projection plus hashed identities; a failed scan never publishes a snapshot.
/// Library callers sharing state must hold `locking::CollectionLocks` through
/// collection and publication; the CLI does this automatically.
pub fn collect(config: &Config, cache_path: Option<&Path>) -> Result<Snapshot> {
    collect_detailed(config, cache_path).map_err(|failure| failure.error)
}
/// Resolve once so destination checks, locking and parsing share the same roots.
pub struct CollectionPlan {
    resolved: Config,
    fingerprint: String,
}
impl CollectionPlan {
    pub fn new(config: &Config) -> std::result::Result<Self, CollectionFailure> {
        let mut active_source = None;
        let resolved =
            crate::discover::resolve_sources(config, &mut active_source).map_err(|error| {
                CollectionFailure {
                    error,
                    source_id: active_source.take(),
                }
            })?;
        validate(&resolved, &mut active_source).map_err(|error| CollectionFailure {
            error,
            source_id: active_source,
        })?;
        Ok(Self {
            resolved,
            fingerprint: hash(&serde_json::to_vec(config).map_err(|_| Error("invalid_config"))?),
        })
    }
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
    pub fn config(&self) -> &Config {
        &self.resolved
    }
    pub fn collect(
        self,
        cache_path: Option<&Path>,
    ) -> std::result::Result<Snapshot, CollectionFailure> {
        let mut active_source = None;
        let mut snapshot =
            collect_inner(&self.resolved, cache_path, &mut active_source).map_err(|error| {
                CollectionFailure {
                    error,
                    source_id: active_source,
                }
            })?;
        // Cache identity includes discovered roots. Fleet identity remains config-id.
        snapshot.configuration_fingerprint = self.fingerprint;
        Ok(snapshot)
    }
}
pub fn validate_sources(config: &Config) -> std::result::Result<(), CollectionFailure> {
    CollectionPlan::new(config).map(|_| ())
}
pub fn collect_detailed(
    config: &Config,
    cache_path: Option<&Path>,
) -> std::result::Result<Snapshot, CollectionFailure> {
    CollectionPlan::new(config)?.collect(cache_path)
}
fn apply_fallback(
    record: &mut Record,
    resolver: &ModelResolver<'_>,
    projections: &ModelProjections<'_>,
    coverage: &mut Coverage,
) -> Result<()> {
    if record.model != "unknown" || resolver.fallbacks.is_empty() {
        return Ok(());
    }
    if projections.alias(resolver, &record.model_key) == Some("unknown") {
        return Ok(()); // Explicit redaction takes precedence over a dated label.
    }
    if let Some(label) = record.day.as_deref().and_then(|day| resolver.fallback(day)) {
        record.model = label.into();
        coverage.unknown_model_records = coverage
            .unknown_model_records
            .checked_sub(1)
            .ok_or(Error("invalid_cache_projection"))?;
    }
    Ok(())
}

fn collect_inner(
    config: &Config,
    cache_path: Option<&Path>,
    active_source: &mut Option<String>,
) -> Result<Snapshot> {
    let roots = validate(config, active_source)?;
    // Resolve bare filenames before checking the parent or creating temp files.
    let cache_path = cache_path
        .map(|p| {
            if p.is_absolute() {
                Ok(p.to_path_buf())
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(p))
                    .map_err(|_| Error("invalid_cache_path"))
            }
        })
        .transpose()?;
    let cache_path = cache_path.as_deref();
    if let Some(path) = cache_path {
        let parent = path.parent().ok_or(Error("invalid_cache_path"))?;
        let canonical = fs::canonicalize(parent).map_err(|_| Error("cache_parent_missing"))?;
        let target = canonical.join(path.file_name().ok_or(Error("invalid_cache_path"))?);
        if roots
            .iter()
            .any(|(_, r)| crate::output::source_contains(r, &target))
        {
            return Err(Error("cache_inside_source"));
        }
        if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(Error("cache_symlink"));
        }
    }
    let fingerprint = hash(&serde_json::to_vec(config).map_err(|_| Error("invalid_config"))?);
    let mut cache = match cache_path {
        Some(p) => match File::open(p) {
            Ok(f) => {
                serde_json::from_reader(BufReader::new(f)).map_err(|_| Error("invalid_cache"))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Cache::default(),
            Err(_) => return Err(Error("cache_read_failed")),
        },
        None => Cache::default(),
    };
    let mut cache_dirty = cache.version != PARSER_VERSION || cache.fingerprint != fingerprint;
    if cache_dirty {
        cache = Cache::default();
    }
    let mut next = Cache {
        version: PARSER_VERSION.into(),
        fingerprint: fingerprint.clone(),
        ..Cache::default()
    };
    let mut statuses: Vec<SourceStatus> = config
        .sources
        .iter()
        .map(|s| SourceStatus {
            source_id: s.id.clone(),
            status: "ok".into(),
            files: 0,
            cache_hits: 0,
            bytes_read: 0,
            coverage: Coverage::default(),
        })
        .collect();
    let mut paths = Vec::new();
    let mut physical = HashSet::new();
    for (i, root) in &roots {
        *active_source = Some(config.sources[*i].id.clone());
        let adapter = config.sources[*i].adapter.as_str();
        let database =
            adapter.ends_with("-sqlite") || (adapter == "opencode-auto" && root.is_file());
        let walker = WalkDir::new(root).follow_links(false);
        let walker = if config.sources[*i].adapter == "agy-sqlite" {
            walker.max_depth(1)
        } else {
            walker
        };
        for entry in walker {
            let entry = entry.map_err(|_| Error("source_unreadable"))?;
            // Claude can alias a subagent log inside the same configured root.
            // Its canonical regular JSONL target is already enumerated by this
            // walk, so skip the alias without following it. Directories, dangling
            // links, other formats and out-of-scope targets still fail closed.
            if entry.file_type().is_symlink() {
                let target = fs::canonicalize(entry.path()).map_err(|_| Error("nested_symlink"))?;
                if !database
                    && target.starts_with(root)
                    && target.is_file()
                    && is_supported_log_file(&config.sources[*i].adapter, &target)
                    && is_supported_log_file(&config.sources[*i].adapter, entry.path())
                {
                    statuses[*i].coverage.deduplicated_symlink_files += 1;
                    continue;
                }
                return Err(Error("nested_symlink"));
            }

            let selected = if database {
                root.is_file()
                    || entry
                        .path()
                        .extension()
                        .is_some_and(|e| e == "db" || e == "sqlite")
            } else {
                is_supported_log_file(&config.sources[*i].adapter, entry.path())
            };
            if !entry.file_type().is_file() || !selected {
                continue;
            }
            #[cfg(unix)]
            let handle = {
                use std::os::unix::fs::MetadataExt;
                let m = fs::metadata(entry.path()).map_err(|_| Error("source_unreadable"))?;
                (m.dev(), m.ino())
            };
            #[cfg(windows)]
            let handle = windows_file_id(entry.path())?;
            #[cfg(not(any(unix, windows)))]
            let handle = {
                if physical.len() >= 4096 {
                    return Err(Error("platform_file_limit"));
                }
                same_file::Handle::from_path(entry.path())
                    .map_err(|_| Error("source_unreadable"))?
            };
            if !physical.insert(handle) {
                return Err(Error("duplicate_physical_file"));
            }
            paths.push((database, *i, entry.into_path()));
        }
    }
    *active_source = None;
    // Dedicated backend logs establish the thread set before SQLite mirror classification.
    paths.sort();
    let has_database = config
        .sources
        .iter()
        .any(|s| s.adapter.ends_with("-sqlite"))
        || paths.iter().any(|(db, _, _)| *db);
    let mut backend_threads = BTreeSet::new();
    let mut backend_turns = BTreeMap::new();
    let mut records: BTreeMap<(usize, String), Record> = BTreeMap::new();
    let mut grok_replays = BTreeMap::<usize, parser::grok::Replays>::new();
    let mut kimi_links: BTreeMap<usize, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    let mut opencode = parser::opencode::History::default();
    let mut codex_modes: BTreeMap<(usize, String), bool> = BTreeMap::new();
    let mut claude_identities: Vec<BTreeMap<String, bool>> =
        vec![BTreeMap::new(); config.sources.len()];
    let mut projections = ModelProjections::new(config);
    for (database, i, path) in paths {
        *active_source = Some(config.sources[i].id.clone());
        let resolver = config.resolver(&config.sources[i].id);
        let key = hash(path.as_os_str().as_encoded_bytes());
        let before = stamp(&path)?;
        let status = &mut statuses[i];
        status.files += 1;
        if config.sources[i].adapter == "cursor-export" && status.files > 1 {
            return Err(Error("overlapping_exports"));
        }

        let sqlite_cacheable = matches!(
            config.sources[i].adapter.as_str(),
            "agy-sqlite" | "hermes-sqlite"
        );
        let quiescent_before = if sqlite_cacheable {
            sqlite_quiescent_stamp(&path)?
        } else {
            None
        };
        let mut cache_stamp_to_store: Option<Stamp> = None;
        let parsed = if database {
            if let Some(qstamp) = quiescent_before.as_ref() {
                if let Some(old) = cache.files.remove(&key).filter(|c| c.stamp == *qstamp) {
                    if !has_sqlite_companions(&path) {
                        status.cache_hits += 1;
                        cache_stamp_to_store = Some(qstamp.clone());
                        old.parsed
                    } else {
                        cache_dirty = true;
                        let (parsed, bytes) = match config.sources[i].adapter.as_str() {
                            "agy-sqlite" => {
                                crate::sqlite::agy::parse_file_with_policy(&path, &resolver, &key)?
                            }
                            "hermes-sqlite" => crate::sqlite::hermes::parse_file_with_policy(
                                &path, &resolver, &key,
                            )?,
                            _ => unreachable!(),
                        };
                        status.bytes_read += bytes;
                        parsed
                    }
                } else {
                    let (parsed, bytes) = match config.sources[i].adapter.as_str() {
                        "agy-sqlite" => {
                            crate::sqlite::agy::parse_file_with_policy(&path, &resolver, &key)?
                        }
                        "hermes-sqlite" => {
                            crate::sqlite::hermes::parse_file_with_policy(&path, &resolver, &key)?
                        }
                        _ => unreachable!(),
                    };
                    status.bytes_read += bytes;
                    if sqlite_quiescent_stamp(&path)?.as_ref() == Some(qstamp) {
                        cache_dirty = true;
                        cache_stamp_to_store = Some(qstamp.clone());
                    }
                    parsed
                }
            } else {
                // Live WAL/journal DB or backend-dependent OpenClaw DB: always query read-only.
                let (parsed, bytes) = match config.sources[i].adapter.as_str() {
                    "agy-sqlite" => {
                        crate::sqlite::agy::parse_file_with_policy(&path, &resolver, &key)?
                    }
                    "hermes-sqlite" => {
                        crate::sqlite::hermes::parse_file_with_policy(&path, &resolver, &key)?
                    }
                    "opencode-sqlite" | "opencode-auto" => {
                        crate::parser::opencode::database(&path, &resolver)?
                    }
                    "openclaw-sqlite" => crate::sqlite::openclaw::parse_file_with_policy(
                        &path,
                        &resolver,
                        &key,
                        &backend_threads,
                        &backend_turns,
                    )?,
                    _ => unreachable!(),
                };
                status.bytes_read += bytes;
                parsed
            }
        } else if let Some(old) = cache.files.remove(&key).filter(|c| c.stamp == before) {
            status.cache_hits += 1;
            cache_stamp_to_store = Some(before.clone());
            old.parsed
        } else {
            cache_dirty = true;
            cache_stamp_to_store = Some(before.clone());
            let f = File::open(&path).map_err(|_| Error("source_unreadable"))?;
            let parser_adapter = match config.sources[i].adapter.as_str() {
                "openclaw-codex-jsonl" => "codex-jsonl",
                "opencode-auto" => "opencode-json",
                "pi-auto" => "pi-jsonl",
                "kimi-auto" => "kimi-jsonl",
                other => other,
            };
            // Limit to size observed at scan start. A concurrent append is left
            // for the next scan; mutation during reading is retried as a failure.
            let limited = f.take(before.len);
            let compressed = is_jsonl_zst(&path)
                || (config.sources[i].adapter == "dsh-jsonl" && is_jsonl_zstd(&path));
            let result = if compressed {
                let decoder = zstd::stream::read::Decoder::new(limited)
                    .map_err(|_| Error("invalid_zstd_stream"))?;
                parser::parse_with_policy(BufReader::new(decoder), parser_adapter, &resolver, &key)?
            } else {
                parser::parse_with_policy(BufReader::new(limited), parser_adapter, &resolver, &key)?
            };
            status.bytes_read += before.len;
            result
        };
        for record in &parsed.records {
            if (record.codex_response_model
                && !matches!(
                    config.sources[i].adapter.as_str(),
                    "codex-jsonl" | "openclaw-codex-jsonl"
                ))
                || !projections.valid(&resolver, &record.model, &record.model_key)
            {
                return Err(Error("invalid_cache_projection"));
            }
        }
        if !database && stamp(&path)? != before {
            return Err(Error("source_changed_during_scan"));
        }
        if config.sources[i].adapter == "openclaw-codex-jsonl" {
            if let Some(thread) = &parsed.codex_thread {
                if parsed.records.iter().any(|r| r.tokens != Tokens::default()) {
                    backend_threads.insert(thread.clone());
                }
            }
            for turn in &parsed.codex_turns {
                if backend_turns
                    .insert(turn.clone(), parsed.codex_thread.clone())
                    .is_some_and(|old| old != parsed.codex_thread)
                {
                    return Err(Error("conflicting_backend_linkage"));
                }
            }
        }
        if !parsed.records.is_empty() {
            if let Some(thread) = &parsed.codex_thread {
                let modern = parsed.coverage.response_usage_records > 0;
                if let Some(previous) = codex_modes.insert((i, thread.clone()), modern) {
                    if previous != modern {
                        return Err(Error("mixed_codex_storage"));
                    }
                }
            }
        }
        if crate::activity::agent(&config.sources[i].adapter) == "opencode" {
            opencode.observe(&parsed)?;
        }
        if crate::activity::agent(&config.sources[i].adapter) == "kimi" {
            let (summaries, children) = kimi_links.entry(i).or_default();
            summaries.extend(parsed.kimi_summaries.iter().cloned());
            children.extend(parsed.kimi_children.iter().cloned());
        }
        if config.sources[i].adapter == "grok-jsonl" {
            grok_replays.entry(i).or_default().observe(&parsed)?;
        }
        add_coverage(&mut status.coverage, &parsed.coverage)?;
        for original in &parsed.records {
            let mut attributed = original.clone();
            // Non-response adapters count coverage per observation. Codex response
            // coverage is reconciled across files before applying a dated label.
            if parsed.coverage.response_usage_records == 0 {
                apply_fallback(
                    &mut attributed,
                    &resolver,
                    &projections,
                    &mut status.coverage,
                )?;
            }
            if config.sources[i].adapter == "openclaw-codex-jsonl" {
                attributed.backend = Some("codex".into());
            }
            if let Some(time) = attributed.event_time {
                let instant = chrono::DateTime::from_timestamp(time, 0)
                    .ok_or(Error("invalid_cache_projection"))?;
                let local =
                    instant.with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap());
                if attributed.day.as_deref() != Some(local.format("%Y-%m-%d").to_string().as_str())
                    || attributed.hour
                        != crate::parser::event_hour(&serde_json::json!(local.to_rfc3339()))
                {
                    return Err(Error("invalid_cache_projection"));
                }
            }
            let r = &attributed;
            if config.sources[i].adapter == "claude-jsonl" {
                let message = r
                    .message_key
                    .as_deref()
                    .ok_or(Error("invalid_cache_identity"))?;
                parser::check_claude_identity(
                    &mut claude_identities[i],
                    message,
                    r.request_present,
                )?;
            }
            // Migration may leave both legacy JSON and database copies on disk.
            let owner = if crate::activity::agent(&config.sources[i].adapter) == "opencode" {
                opencode.owner(&r.key, i)
            } else {
                i
            };
            let rk = (owner, r.key.clone());
            if let Some(old) = records.get_mut(&rk) {
                if old.event_time != r.event_time {
                    old.event_time = None;
                }
                // One response can be replayed in another rollout or cache entry.
                // Remove the discarded observation's unknown-model contribution.
                let authoritative = old.codex_response_model || r.codex_response_model;
                if parsed.coverage.response_usage_records > 0 {
                    if old.codex_response_model
                        && r.codex_response_model
                        && old.model_key != r.model_key
                    {
                        return Err(Error("conflicting_response_replay"));
                    }
                    let discarded_unknown = if r.codex_response_model {
                        let unknown = old.model == "unknown";
                        old.model.clone_from(&r.model);
                        old.model_key.clone_from(&r.model_key);
                        old.codex_response_model = true;
                        unknown
                    } else {
                        r.model == "unknown"
                    };
                    if discarded_unknown {
                        status.coverage.unknown_model_records = status
                            .coverage
                            .unknown_model_records
                            .checked_sub(1)
                            .ok_or(Error("invalid_cache_projection"))?;
                    }
                }
                if config.sources[i].adapter == "claude-jsonl" {
                    parser::merge_claude(old, r.clone(), &mut status.coverage)?;
                } else if old.messages != r.messages
                    || old.tokens != r.tokens
                    || old.day != r.day
                    || old.hour != r.hour
                    || old.execution_role != r.execution_role
                    || (!authoritative && old.model_key != r.model_key)
                    || old.backend != r.backend
                    || old.provider != r.provider
                    || old.time_basis != r.time_basis
                    || old.interval != r.interval
                    || old.usage_kind != r.usage_kind
                {
                    return Err(Error("conflicting_replay"));
                }
            } else {
                records.insert(rk, r.clone());
            }
        }
        if let Some(store_stamp) = cache_stamp_to_store {
            next.files.insert(
                key,
                Cached {
                    stamp: store_stamp,
                    parsed,
                },
            );
        }
    }
    for (i, (summaries, children)) in kimi_links {
        statuses[i].coverage.unclassified_usage_records +=
            summaries.difference(&children).count() as u64;
    }
    opencode.reconcile(&mut records);
    for (source, replays) in grok_replays {
        *active_source = Some(config.sources[source].id.clone());
        replays.reconcile(source, &mut records)?;
    }
    *active_source = None;
    // Empty export locations provide no evidence of usage or of a real zero.
    // An automatic source that found no location at all (harness not used on
    // this host) is reported empty without that gap.
    let missing_logs = config
        .sources
        .iter()
        .zip(&statuses)
        .any(|(source, status)| {
            status.files == 0
                && !source.paths.is_empty()
                && matches!(
                    source.adapter.as_str(),
                    "opencode-json"
                        | "opencode-auto"
                        | "pi-auto"
                        | "pi-jsonl"
                        | "kimi-auto"
                        | "kimi-jsonl"
                        | "qwen-jsonl"
                        | "grok-jsonl"
                        | "gemini-chats"
                        | "copilot-otel"
                        | "cursor-export"
                        | "antigravity-jsonl"
                )
        });
    let mut activity =
        crate::activity::project(config, &records, &statuses, Utc::now().timestamp())?;
    activity.coverage_complete &= !missing_logs;
    type GroupKey = (
        usize,
        String,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<u8>,
        Option<String>,
    );
    let mut grouped: BTreeMap<GroupKey, (Tokens, Option<UsageInterval>, MessageCount)> =
        BTreeMap::new();
    let mut totals = Tokens::default();
    for ((i, _), mut r) in records {
        if !matches!(
            config.sources[i].adapter.as_str(),
            "hermes-sqlite" | "grok-jsonl"
        ) && r.messages != MessageCount::default()
            && r.messages != MessageCount::one()
        {
            return Err(Error("invalid_cache_projection"));
        }
        *active_source = Some(config.sources[i].id.clone());
        if statuses[i].coverage.response_usage_records > 0 && r.model == "unknown" {
            let resolver = config.resolver(&config.sources[i].id);
            apply_fallback(&mut r, &resolver, &projections, &mut statuses[i].coverage)?;
        }
        if r.claude_usage_stage == 1 {
            statuses[i].coverage.unclassified_usage_records += 1;
            continue;
        }
        if r.day.is_none() {
            statuses[i].coverage.unallocated_tokens = statuses[i]
                .coverage
                .unallocated_tokens
                .checked_add(r.tokens.total()?)
                .ok_or(Error("token_overflow"))?;
        }
        totals = totals.checked_add(r.tokens)?;
        let basis = r.time_basis.unwrap_or_else(|| {
            if r.day.is_some() {
                "event_timestamp".into()
            } else {
                "unallocated".into()
            }
        });
        let key = (
            i,
            r.model,
            r.day,
            basis,
            r.usage_kind,
            r.backend,
            r.provider,
            r.hour,
            r.execution_role,
        );
        if let Some((tokens, bounds, messages)) = grouped.get_mut(&key) {
            *tokens = tokens.checked_add(r.tokens)?;
            *messages = messages.checked_add(r.messages)?;
            if let (Some(a), Some(b)) = (bounds.as_mut(), r.interval.as_ref()) {
                a.merge(b);
            } else {
                *bounds = None;
            }
        } else {
            grouped.insert(key, (r.tokens, r.interval, r.messages));
        }
    }
    *active_source = None;
    for s in &mut statuses {
        if s.files == 0 {
            s.status = "empty".into();
        } else if s.coverage.unmetered_files == s.files {
            s.status = "unmetered".into();
        } else if s.coverage.unclassified_usage_records > 0
            || s.coverage.failed_call_records > 0
            || s.coverage.unmetered_files > 0
            || s.coverage.invalid_cache_ttl_records > 0
            || s.coverage.unclassified_fork_prefix_records > 0
            || s.coverage.negative_residual_records > 0
            || s.coverage.orphan_usage_records > 0
            || s.coverage.missing_backend_threads > 0
        {
            s.status = "partial".into();
        }
    }
    // Merging open intervals can leave neither bound known. Normalize that
    // bucket to unallocated, then coalesce with any already unallocated rows.
    let mut normalized: BTreeMap<GroupKey, (Tokens, Option<UsageInterval>, MessageCount)> =
        BTreeMap::new();
    for (mut key, (tokens, mut bounds, messages)) in grouped {
        if bounds
            .as_ref()
            .is_some_and(|b| b.start.is_none() && b.end.is_none())
        {
            bounds = None;
            key.3 = "unallocated".into();
        }
        if let Some((old, _, old_messages)) = normalized.get_mut(&key) {
            *old = old.checked_add(tokens)?;
            *old_messages = old_messages.checked_add(messages)?;
        } else {
            normalized.insert(key, (tokens, bounds, messages));
        }
    }
    let rows = normalized
        .into_iter()
        .map(
            |(
                (i, model, day, time_basis, usage_kind, backend, provider, hour, execution_role),
                (tokens, interval, messages),
            )| {
                Row {
                    source_id: config.sources[i].id.clone(),
                    agent: crate::activity::agent(&config.sources[i].adapter).into(),
                    model,
                    day,
                    hour,
                    execution_role,
                    time_basis,
                    usage_kind,
                    backend,
                    provider,
                    interval,
                    tokens,
                    messages,
                }
            },
        )
        .collect();
    let coverage_complete = !missing_logs
        && statuses.iter().all(|s| {
            let c = &s.coverage;
            c.missing_backend_threads == 0
                && c.negative_residual_records == 0
                && c.orphan_usage_records == 0
                && c.unclassified_usage_records == 0
                && c.missing_identity_records == 0
                && c.ambiguous_time_records == 0
                && c.invalid_cache_ttl_records == 0
                && c.unmetered_files == 0
                && c.unclassified_fork_prefix_records == 0
                && c.pending_files == 0
                && c.unknown_total_carry == 0
                && c.missing_time_records == 0
                && c.unknown_model_records == 0
                && c.unsupported_fields == 0
                && c.unknown_type_records == 0
                && c.counter_resets == 0
                && c.failed_call_records == 0
                && c.unallocated_tokens == 0
        });
    let snapshot = Snapshot {
        reuse_age_ms: None,
        recent_activity: Some(activity),
        schema_version: 1,
        collector_version: env!("CARGO_PKG_VERSION").into(),
        parser_version: PARSER_VERSION.into(),
        host_id: config.host_id.clone(),
        configuration_fingerprint: fingerprint,
        generated_at: Utc::now().to_rfc3339(),
        timezone: "Asia/Singapore".into(),
        complete: true,
        coverage_complete,
        sources: statuses,
        rows,
        totals,
        cost: None,
        sqlite_version: has_database.then(|| rusqlite::version().to_owned()),
    };
    // Cached projections pass the same outbound contract as freshly parsed
    // records. Never publish arbitrary cached text as a model/date/backend.
    if snapshot
        .rows
        .iter()
        .any(|row| !config.resolver(&row.source_id).permits(&row.model))
    {
        return Err(Error("invalid_cache_projection"));
    }
    crate::output::summary(&snapshot)?;
    cache_dirty |= !cache.files.is_empty();
    if let Some(p) = cache_path.filter(|_| cache_dirty) {
        let mut temp = tempfile::NamedTempFile::new_in(p.parent().unwrap())
            .map_err(|_| Error("cache_write_failed"))?;
        {
            let mut writer = BufWriter::with_capacity(128 * 1024, temp.as_file_mut());
            serde_json::to_writer(&mut writer, &next).map_err(|_| Error("cache_write_failed"))?;
            writer.flush().map_err(|_| Error("cache_write_failed"))?;
        }
        temp.as_file()
            .sync_all()
            .map_err(|_| Error("cache_write_failed"))?;
        temp.persist(p).map_err(|_| Error("cache_write_failed"))?;
    }
    Ok(snapshot)
}
fn add_coverage(a: &mut Coverage, b: &Coverage) -> Result<()> {
    macro_rules! add { ($($f:ident),*) => {$ (a.$f=a.$f.checked_add(b.$f).ok_or(Error("coverage_overflow"))?;)*}; }
    add!(
        usage_records,
        deduplicated_symlink_files,
        input_reclassifications,
        runtime_usage_records,
        missing_backend_threads,
        auxiliary_usage_records,
        residual_usage_records,
        negative_residual_records,
        orphan_usage_records,
        unclassified_usage_records,
        missing_identity_records,
        ambiguous_time_records,
        invalid_cache_ttl_records,
        unmetered_files,
        unclassified_fork_prefix_records,
        response_usage_records,
        mirrored_usage_records,
        context_estimate_records,
        pending_files,
        unknown_total_carry,
        missing_time_records,
        unknown_model_records,
        unsupported_fields,
        unknown_type_records,
        counter_resets,
        failed_call_records,
        counter_restarts,
        streaming_regressions,
        unallocated_tokens
    );
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn windows_file_id_deduplicates_hardlinks_without_holding_handles() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.jsonl");
        let b = dir.path().join("b.jsonl");
        let link = dir.path().join("a-link.jsonl");
        fs::write(&a, b"one").unwrap();
        fs::write(&b, b"two").unwrap();
        fs::hard_link(&a, &link).unwrap();

        let id_a = windows_file_id(&a).unwrap();
        let id_link = windows_file_id(&link).unwrap();
        let id_b = windows_file_id(&b).unwrap();
        assert_eq!(id_a, id_link);
        assert_ne!(id_a, id_b);

        // Handles must already be closed so removing files succeeds immediately on Windows.
        fs::remove_file(&link).unwrap();
        fs::remove_file(&a).unwrap();
        fs::remove_file(&b).unwrap();
    }
}
