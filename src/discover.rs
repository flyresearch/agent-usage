//! Read-only discovery of local agent usage paths.
//!
//! Two mechanisms exist. Fixed candidates check known standard locations for
//! adapters whose roots have no distinctive layout. Directory rules recognise
//! Codex and Claude Code session roots by their on-disk structure wherever they
//! sit under HOME, process-visible override directories or configured roots.
//! Discovery lists directory entries only: it never opens session bodies or
//! credentials, never follows directory symlinks and never mutates
//! configuration.

use crate::{hash, label, Config, Error, Result, Source};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryReport {
    pub schema_version: u32,
    pub kind: String,
    pub sources: Vec<Source>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy)]
enum EntryKind {
    Directory,
    File,
}

struct CandidateSpec {
    id: &'static str,
    adapter: &'static str,
    kind: EntryKind,
    rel_paths: &'static [&'static str],
    env_dirs: &'static [(&'static str, &'static str)],
}

const CANDIDATES: &[CandidateSpec] = &[
    CandidateSpec {
        id: "workbuddy",
        adapter: "workbuddy-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".workbuddy/projects", ".codebuddy/projects"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "agy",
        adapter: "agy-sqlite",
        kind: EntryKind::Directory,
        rel_paths: &[".gemini/antigravity-cli/conversations"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "hermes",
        adapter: "hermes-sqlite",
        kind: EntryKind::File,
        rel_paths: &[".hermes/state.db"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "openclaw",
        adapter: "openclaw-sqlite",
        kind: EntryKind::File,
        rel_paths: &[".openclaw/state.db", ".openclaw/openclaw.db"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "openclaw-codex",
        adapter: "openclaw-codex-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".openclaw/codex/sessions"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "dsh",
        adapter: "dsh-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".dsh/sessions"],
        env_dirs: &[("DSH_HOME", "sessions")],
    },
    CandidateSpec {
        id: "opencode",
        adapter: "opencode-sqlite",
        kind: EntryKind::File,
        rel_paths: &[
            ".local/share/opencode/opencode.db",
            ".local/share/opencode/opencode-next.db",
        ],
        env_dirs: &[
            ("XDG_DATA_HOME", "opencode/opencode.db"),
            ("XDG_DATA_HOME", "opencode/opencode-next.db"),
        ],
    },
    CandidateSpec {
        id: "opencode-legacy",
        adapter: "opencode-json",
        kind: EntryKind::Directory,
        rel_paths: &[".local/share/opencode/storage/message"],
        env_dirs: &[("XDG_DATA_HOME", "opencode/storage/message")],
    },
    CandidateSpec {
        id: "pi",
        adapter: "pi-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".pi/agent/sessions", ".pi/free-agent/sessions"],
        env_dirs: &[
            ("PI_CODING_AGENT_DIR", "sessions"),
            ("PI_CODING_AGENT_SESSION_DIR", ""),
        ],
    },
    CandidateSpec {
        id: "kimi",
        adapter: "kimi-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".kimi/sessions", ".kimi-code/sessions"],
        env_dirs: &[
            ("KIMI_CODE_HOME", "sessions"),
            ("KIMI_SHARE_DIR", "sessions"),
        ],
    },
    CandidateSpec {
        id: "qwen",
        adapter: "qwen-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".qwen/projects"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "grok",
        adapter: "grok-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".grok/sessions"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "gemini",
        adapter: "gemini-chats",
        kind: EntryKind::Directory,
        rel_paths: &[".gemini/tmp"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "antigravity",
        adapter: "antigravity-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".config/tokscale/antigravity-cache/sessions"],
        env_dirs: &[],
    },
];

pub fn resolve_default_home() -> Result<PathBuf> {
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(home);
        if p.is_absolute() {
            return Ok(p);
        }
    }
    if let Some(profile) = env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(profile);
        if p.is_absolute() {
            return Ok(p);
        }
    }
    if let (Some(drive), Some(path)) = (
        env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
        env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
    ) {
        let mut combined = drive;
        combined.push(path);
        let p = PathBuf::from(combined);
        if p.is_absolute() {
            return Ok(p);
        }
    }
    Err(Error("home_not_found"))
}

fn candidates(spec: &CandidateSpec, home: &Path, include_env: bool) -> Result<Vec<PathBuf>> {
    let mut raw_candidates = Vec::new();
    if include_env {
        for (var, suffix) in spec.env_dirs {
            if let Some(val) = env::var_os(var).filter(|v| !v.is_empty()) {
                let mut base = PathBuf::from(val);
                if var.starts_with("PI_") || var.starts_with("KIMI_") {
                    if let Ok(rest) = base.strip_prefix("~") {
                        base = home.join(rest);
                    }
                }
                if base.is_absolute() {
                    raw_candidates.push(base.join(suffix));
                }
            }
        }
    }
    for rel in spec.rel_paths {
        raw_candidates.push(home.join(rel));
    }

    match spec.adapter {
        "pi-jsonl" => {
            // Pi Free shares a root but isolated model profiles can also save sessions.
            let profiles = home.join(".pi/free-agent/model-profiles");
            let entries = match fs::read_dir(profiles) {
                Ok(entries) => Some(entries),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(_) => return Err(Error("source_unreadable")),
            };
            if let Some(entries) = entries {
                for entry in entries {
                    let entry = entry.map_err(|_| Error("source_unreadable"))?;
                    if entry
                        .file_type()
                        .map_err(|_| Error("source_unreadable"))?
                        .is_dir()
                        && entry.file_name().to_str().is_some_and(|s| {
                            s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    {
                        raw_candidates.push(entry.path().join("sessions"));
                    }
                }
            }
        }
        "opencode-sqlite" => {
            let data = if include_env {
                env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
            } else {
                None
            };
            let standard = home.join(".local/share");
            let active = data.as_deref().unwrap_or(&standard);
            for root in [active, standard.as_path()] {
                for channel in ["dev", "beta", "preview", "nightly", "canary", "stable"] {
                    raw_candidates.push(root.join(format!("opencode/opencode-{channel}.db")));
                }
            }
            if include_env {
                if let Some(db) =
                    env::var_os("OPENCODE_DB").filter(|db| !db.is_empty() && db != ":memory:")
                {
                    raw_candidates.push(active.join("opencode").join(db));
                }
            }
        }
        _ => (),
    }
    if matches!(
        spec.adapter,
        "pi-jsonl" | "opencode-sqlite" | "opencode-json"
    ) {
        raw_candidates.sort();
        raw_candidates.dedup();
    }
    Ok(raw_candidates)
}

/// Expand only sources explicitly opted into automatic discovery. Explicit
/// additional paths remain mandatory and all roots pass normal validation.
/// An automatic source that finds nothing (a harness not yet used on this
/// host) stays as a source with no paths, reported as `empty`; it neither
/// fails the host nor disappears from the snapshot.
/// Rule sources (`codex-auto`, `claude-auto`) become one concrete source per
/// discovered root; see [`expand_rule_sources`].
/// Automatic sources that check fixed locations: adapter, the [`CANDIDATES`]
/// they read, and the concrete adapter a found source becomes (`None` keeps
/// the automatic adapter, whose parser handles several layouts).
pub(crate) const FIXED_AUTO: &[(&str, &[&str], Option<&str>)] = &[
    ("pi-auto", &["pi"], None),
    ("kimi-auto", &["kimi"], None),
    ("opencode-auto", &["opencode", "opencode-legacy"], None),
    ("qwen-auto", &["qwen"], Some("qwen-jsonl")),
    ("grok-auto", &["grok"], Some("grok-jsonl")),
    ("gemini-auto", &["gemini"], Some("gemini-chats")),
    ("dsh-auto", &["dsh"], Some("dsh-jsonl")),
    ("workbuddy-auto", &["workbuddy"], Some("workbuddy-jsonl")),
    ("agy-auto", &["agy"], Some("agy-sqlite")),
    ("hermes-auto", &["hermes"], Some("hermes-sqlite")),
];

/// Whether an adapter is resolved by automatic discovery.
pub(crate) fn is_auto(adapter: &str) -> bool {
    FIXED_AUTO.iter().any(|(a, _, _)| *a == adapter) || RULES.iter().any(|r| r.auto == adapter)
}

pub(crate) fn resolve_sources(config: &Config, active: &mut Option<String>) -> Result<Config> {
    let mut resolved = config.clone();
    for source in &mut resolved.sources {
        let Some(&(_, ids, concrete)) = FIXED_AUTO
            .iter()
            .find(|(a, _, _)| *a == source.adapter.as_str())
        else {
            continue;
        };
        *active = crate::label(&source.id).then(|| source.id.clone());
        let home = resolve_default_home()?;
        let mut seen: Vec<PathBuf> = source
            .paths
            .iter()
            .filter_map(|p| fs::canonicalize(p).ok())
            .collect();
        for spec in CANDIDATES.iter().filter(|s| ids.contains(&s.id)) {
            for path in candidates(spec, &home, true)? {
                let root = match fs::canonicalize(&path) {
                    Ok(root) => root,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => return Err(Error("source_unreadable")),
                };
                if seen.contains(&root) {
                    continue;
                }
                if !match spec.kind {
                    EntryKind::Directory => root.is_dir(),
                    EntryKind::File => root.is_file(),
                } {
                    return Err(Error("invalid_source_config"));
                }
                seen.push(root.clone());
                source.paths.push(root);
            }
        }
        if let Some(adapter) = concrete.filter(|_| !source.paths.is_empty()) {
            source.adapter = adapter.into();
        }
    }
    expand_rule_sources(&mut resolved, active)?;
    *active = None;
    Ok(resolved)
}

/// Discover existing local agent log directories and databases under `home`.
/// Codex and Claude Code roots are found by directory rules and listed one per
/// root with the same derived IDs that `codex-auto` / `claude-auto` produce.
/// When `include_env` is true, also checks well-known explicit override env
/// vars (`CODEX_HOME`, `CLAUDE_CONFIG_DIR`, XDG base directories and others).
pub fn discover_in_home(home: &Path, include_env: bool) -> Result<DiscoveryReport> {
    if !home.is_absolute() || !home.is_dir() {
        return Err(Error("invalid_home_directory"));
    }
    let canonical_home = fs::canonicalize(home).map_err(|_| Error("invalid_home_directory"))?;

    let mut claimed_roots: Vec<PathBuf> = Vec::new();
    let mut sources = Vec::new();

    let rules: Vec<&'static Rule> = RULES.iter().collect();
    for (rule, root) in standard_roots(&canonical_home, include_env, &rules, false)? {
        claimed_roots.push(root.clone());
        sources.push(Source {
            id: derived_id(rule.name, &root, &canonical_home),
            adapter: rule.adapter.to_string(),
            paths: vec![root],
        });
    }

    for spec in CANDIDATES {
        let raw_candidates = candidates(spec, home, include_env)?;
        let mut matched = Vec::new();
        for candidate in raw_candidates {
            let Ok(canonical) = fs::canonicalize(&candidate) else {
                continue;
            };
            let readable = match spec.kind {
                EntryKind::Directory => canonical.is_dir() && fs::read_dir(&canonical).is_ok(),
                EntryKind::File => canonical.is_file() && fs::File::open(&canonical).is_ok(),
            };
            if !readable || overlaps_any(&canonical, &claimed_roots) {
                continue;
            }
            claimed_roots.push(canonical.clone());
            matched.push(canonical);
        }

        if !matched.is_empty() {
            sources.push(Source {
                id: spec.id.to_string(),
                adapter: spec.adapter.to_string(),
                paths: matched,
            });
        }
    }

    Ok(DiscoveryReport {
        schema_version: 1,
        kind: "discovered_sources".to_string(),
        sources,
        notes: vec![
            "Discovery inspects known standard locations and Codex/Claude session directory layouts under HOME; review paths before saving configuration.".to_string(),
        ],
    })
}

fn overlaps_any(candidate: &Path, existing: &[PathBuf]) -> bool {
    existing
        .iter()
        .any(|prev| candidate == prev || candidate.starts_with(prev) || prev.starts_with(candidate))
}

/// A directory rule binds a recognisable session-root layout to a concrete
/// parser adapter. A directory matches when its name is `dir`, its parent and
/// grandparent names pass `owner`, and `layout` finds evidence of sessions by
/// listing entries (file bodies are never opened).
struct Rule {
    name: &'static str,
    auto: &'static str,
    adapter: &'static str,
    dir: &'static str,
    owner: fn(Option<&str>, Option<&str>) -> bool,
    layout: fn(&Path) -> io::Result<bool>,
    /// Override variables that name this agent's home; `<value>/<dir>` is
    /// accepted with the layout check alone because the variable declares
    /// ownership even when the directory has an arbitrary name.
    env: &'static [&'static str],
}

const RULES: &[Rule] = &[
    Rule {
        name: "codex",
        auto: "codex-auto",
        adapter: "codex-jsonl",
        dir: "sessions",
        // OpenClaw's dedicated Codex home has OpenClaw accounting and backend
        // linkage (`openclaw-codex-jsonl`); it is never plain Codex usage.
        owner: |parent, grandparent| !(parent == Some("codex") && grandparent == Some(".openclaw")),
        layout: codex_layout,
        env: &["CODEX_HOME"],
    },
    Rule {
        name: "claude",
        auto: "claude-auto",
        adapter: "claude-jsonl",
        dir: "projects",
        // `projects/` is a common name (WorkBuddy, Qwen use it with other
        // formats), so Claude ownership comes from the config directory name:
        // `.claude`, `claude` or per-account variants such as `.claude-work`.
        owner: |parent, _| {
            parent.is_some_and(|p| {
                let p = p.strip_prefix('.').unwrap_or(p);
                p == "claude" || p.starts_with("claude-") || p.starts_with("claude_")
            })
        },
        layout: claude_layout,
        env: &["CLAUDE_CONFIG_DIR"],
    },
];

/// Session directories are matched at most this many levels below a scan
/// root. The deepest known layout is five levels below HOME
/// (`.local/share/<app>/<CODEX_HOME>/sessions`); one more level allows a
/// wrapper profile directory. A full HOME walk at this depth measured about
/// 43k directories and 0.25 s warm on a developer macOS machine, versus 112k
/// and 0.66 s at depth 8. Deeper roots can be listed in `paths`.
const MAX_DEPTH: usize = 6;

/// Never descended into: version-control and dependency trees, caches,
/// toolchains, trash, archives/backups/VMs (no automatic historical copies),
/// credential stores, and nested `home` / `Users` trees. The latter are
/// copied or wrapper home directories (another machine's mirrored home, a
/// container root, a sandbox HOME); counting them would duplicate usage that
/// belongs to another host or tool. A scan root itself is never skipped.
const SKIPPED: &[&str] = &[
    "home",
    "users",
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".cache",
    "caches",
    ".npm",
    ".pnpm-store",
    ".yarn",
    ".bun",
    ".cargo",
    ".rustup",
    ".gradle",
    ".m2",
    ".nvm",
    ".pyenv",
    ".conda",
    "miniconda3",
    "anaconda3",
    ".trash",
    ".trashes",
    "trash",
    ".docker",
    ".orbstack",
    ".lima",
    ".colima",
    ".vagrant.d",
    "virtualbox vms",
    ".ssh",
    ".gnupg",
    ".aws",
    ".kube",
    ".password-store",
];

/// Skipped directly under HOME only: OS-managed and privacy-protected user
/// folders. Listing them can trigger macOS privacy prompts or permission
/// failures; agent session roots do not live there by default.
const SKIPPED_IN_HOME: &[&str] = &[
    "Library",
    "Applications",
    "Desktop",
    "Documents",
    "Downloads",
    "Movies",
    "Music",
    "Pictures",
    "Public",
    "AppData",
];

/// Process-visible base directories scanned in addition to HOME when set.
const ENV_SCAN_ROOTS: &[&str] = &["XDG_DATA_HOME", "XDG_CONFIG_HOME"];

fn skipped(name: &str, top_of_home: bool) -> bool {
    let lower = name.to_ascii_lowercase();
    SKIPPED.contains(&lower.as_str())
        || lower.contains("backup")
        || lower.contains("archive")
        || (top_of_home && SKIPPED_IN_HOME.contains(&name))
}

fn digits(name: &str, len: usize) -> bool {
    name.len() == len && name.bytes().all(|b| b.is_ascii_digit())
}

fn is_rollout(name: &str) -> bool {
    name.starts_with("rollout-") && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
}

/// Codex keeps `rollout-*.jsonl[.zst]` under `sessions/YYYY/MM/DD/` (older
/// builds wrote them directly in `sessions/`). Return on the first rollout.
fn codex_layout(dir: &Path) -> io::Result<bool> {
    fn dated(dir: &Path, levels: usize) -> io::Result<bool> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let found = match levels {
                0 => kind.is_file() && is_rollout(&name),
                _ => kind.is_dir() && digits(&name, 2) && dated(&entry.path(), levels - 1)?,
            };
            if found {
                return Ok(true);
            }
        }
        Ok(false)
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if (kind.is_file() && is_rollout(&name))
            || (kind.is_dir() && digits(&name, 4) && dated(&entry.path(), 2)?)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Claude Code keeps `<encoded project>/<session>.jsonl` under `projects/`.
fn claude_layout(dir: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        for file in fs::read_dir(entry.path())? {
            let file = file?;
            if file.file_type()?.is_file() && file.path().extension().is_some_and(|e| e == "jsonl")
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn name_of(path: Option<&Path>) -> Option<&str> {
    path.and_then(Path::file_name).and_then(|n| n.to_str())
}

impl Rule {
    fn claims(&self, dir: &Path) -> bool {
        let parent = dir.parent();
        name_of(Some(dir)) == Some(self.dir)
            && (self.owner)(name_of(parent), name_of(parent.and_then(Path::parent)))
    }
}

/// Walk `root` (canonical) without following symlinks or crossing file
/// systems and record every directory claimed by one of `rules`. A matched
/// root is not descended further. Unrelated unreadable directories are
/// skipped; in `strict` (collection) mode an unreadable candidate session
/// directory or root fails instead of silently hiding usage.
fn scan(
    root: &Path,
    home: bool,
    rules: &[&'static Rule],
    strict: bool,
    out: &mut Vec<(&'static Rule, PathBuf)>,
) -> Result<()> {
    let mut walk = WalkDir::new(root)
        .follow_links(false)
        .same_file_system(true)
        .max_depth(MAX_DEPTH)
        .into_iter();
    while let Some(entry) = walk.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) if strict && e.path() == Some(root) => return Err(Error("source_unreadable")),
            Err(_) => continue,
        };
        if !entry.file_type().is_dir() {
            continue;
        }
        if entry.depth() > 0 {
            if let Some(name) = entry.file_name().to_str() {
                if skipped(name, home && entry.depth() == 1) {
                    walk.skip_current_dir();
                    continue;
                }
            }
        }
        let Some(rule) = rules.iter().find(|r| r.claims(entry.path())) else {
            continue;
        };
        match (rule.layout)(entry.path()) {
            Ok(true) => {
                out.push((rule, entry.path().to_path_buf()));
                walk.skip_current_dir();
            }
            Ok(false) => {}
            Err(_) if strict => return Err(Error("source_unreadable")),
            Err(_) => {}
        }
    }
    Ok(())
}

fn env_dir(var: &str) -> Option<PathBuf> {
    env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// Canonicalize an optional root: absent is `None`, other failures are errors
/// in strict mode.
fn existing(path: &Path, strict: bool) -> Result<Option<PathBuf>> {
    match fs::canonicalize(path) {
        Ok(p) if p.is_dir() => Ok(Some(p)),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound || !strict => Ok(None),
        Err(_) => Err(Error("source_unreadable")),
    }
}

/// Rule matches under HOME plus, when `include_env`, agent override
/// directories and XDG base directories. Sorted by rule then path, unique.
fn standard_roots(
    home: &Path,
    include_env: bool,
    rules: &[&'static Rule],
    strict: bool,
) -> Result<Vec<(&'static Rule, PathBuf)>> {
    let mut found = Vec::new();
    scan(home, true, rules, strict, &mut found)?;
    if include_env {
        for rule in rules {
            for var in rule.env {
                let Some(dir) = env_dir(var) else { continue };
                let Some(dir) = existing(&dir.join(rule.dir), strict)? else {
                    continue;
                };
                match (rule.layout)(&dir) {
                    Ok(true) => found.push((*rule, dir)),
                    Ok(false) => {}
                    Err(_) if strict => return Err(Error("source_unreadable")),
                    Err(_) => {}
                }
            }
        }
        for var in ENV_SCAN_ROOTS {
            if let Some(dir) = env_dir(var) {
                if let Some(dir) = existing(&dir, strict)? {
                    scan(&dir, false, rules, strict, &mut found)?;
                }
            }
        }
    }
    let order = |rule: &Rule| RULES.iter().position(|r| r.name == rule.name);
    found.sort_by(|a, b| (order(a.0), &a.1).cmp(&(order(b.0), &b.1)));
    found.dedup_by(|a, b| a.1 == b.1);
    Ok(found)
}

/// Stable, path-free source ID for one discovered root: the configured
/// prefix plus 8 hex digits of SHA-256 over the root's HOME-relative path
/// (absolute outside HOME). The same layout yields the same ID on every
/// host and across runs; the snapshot never contains the path itself.
fn derived_id(prefix: &str, root: &Path, home: &Path) -> String {
    let key = match root.strip_prefix(home) {
        Ok(rel) => {
            let parts: Vec<_> = rel.iter().map(|c| c.to_string_lossy()).collect();
            format!("~/{}", parts.join("/"))
        }
        Err(_) => root.to_string_lossy().into_owned(),
    };
    format!("{prefix}.{}", &hash(key.as_bytes())[..8])
}

fn wildcard(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some(b'*'), _) => {
            wildcard(&pattern[1..], name) || (!name.is_empty() && wildcard(pattern, &name[1..]))
        }
        (Some(b'?'), Some(_)) => wildcard(&pattern[1..], &name[1..]),
        (Some(p), Some(n)) if p == n => wildcard(&pattern[1..], &name[1..]),
        _ => false,
    }
}

/// Expand `*` / `?` within individual path components (no `**`, no `~` or
/// variables) to existing canonical directories. A literal path that exists
/// but is not a directory is a configuration error; non-directory wildcard
/// matches are ignored.
fn expand(pattern: &Path) -> Result<Vec<PathBuf>> {
    let mut current = vec![PathBuf::new()];
    let mut glob = false;
    for component in pattern.components() {
        let text = component.as_os_str().to_str();
        let Some(part) = text.filter(|t| t.contains(['*', '?'])) else {
            for path in &mut current {
                path.push(component);
            }
            continue;
        };
        glob = true;
        let mut next = Vec::new();
        for base in &current {
            let entries = match fs::read_dir(base) {
                Ok(entries) => entries,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Err(Error("source_unreadable")),
            };
            for entry in entries {
                let entry = entry.map_err(|_| Error("source_unreadable"))?;
                if let Some(name) = entry.file_name().to_str() {
                    if wildcard(part.as_bytes(), name.as_bytes()) {
                        next.push(base.join(name));
                    }
                }
            }
        }
        current = next;
    }
    let mut dirs = BTreeSet::new();
    for path in current {
        match fs::canonicalize(&path) {
            Ok(dir) if dir.is_dir() => {
                dirs.insert(dir);
            }
            Ok(_) if glob => {}
            Ok(_) => return Err(Error("source_must_be_directory")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(Error("source_unreadable")),
        }
    }
    Ok(dirs.into_iter().collect())
}

/// Replace each `codex-auto` / `claude-auto` source with one concrete source
/// per session root its rule finds under HOME, override directories and the
/// source's own `paths` (absolute directories or component wildcards, each
/// required to yield at least one root). Roots equal to a path of another
/// source stay with that source and are not read twice; nested overlaps are
/// left for validation to reject. A rule source that finds no root at all stays
/// as itself with no paths and is reported `empty`.
fn expand_rule_sources(config: &mut Config, active: &mut Option<String>) -> Result<()> {
    let wanted: Vec<&'static Rule> = RULES
        .iter()
        .filter(|r| config.sources.iter().any(|s| s.adapter == r.auto))
        .collect();
    if wanted.is_empty() {
        return Ok(());
    }
    for rule in &wanted {
        if let Some(extra) = config
            .sources
            .iter()
            .filter(|s| s.adapter == rule.auto)
            .nth(1)
        {
            *active = label(&extra.id).then(|| extra.id.clone());
            return Err(Error("invalid_source_config"));
        }
    }
    let home = fs::canonicalize(resolve_default_home()?).map_err(|_| Error("home_not_found"))?;
    let standard = standard_roots(&home, true, &wanted, true)?;
    let claimed: Vec<PathBuf> = config
        .sources
        .iter()
        .filter(|s| !RULES.iter().any(|r| r.auto == s.adapter))
        .flat_map(|s| &s.paths)
        .filter_map(|p| fs::canonicalize(p).ok())
        .collect();
    let mut sources = Vec::with_capacity(config.sources.len());
    for source in std::mem::take(&mut config.sources) {
        let Some(rule) = RULES.iter().find(|r| r.auto == source.adapter) else {
            sources.push(source);
            continue;
        };
        *active = label(&source.id).then(|| source.id.clone());
        if !label(&source.id) {
            return Err(Error("invalid_source_config"));
        }
        let mut roots: BTreeSet<PathBuf> = standard
            .iter()
            .filter(|(r, _)| r.name == rule.name)
            .map(|(_, p)| p.clone())
            .collect();
        for pattern in &source.paths {
            if !pattern.is_absolute() {
                return Err(Error("path_must_be_absolute"));
            }
            let mut found = Vec::new();
            for dir in expand(pattern)? {
                scan(&dir, false, &[rule], true, &mut found)?;
            }
            if found.is_empty() {
                return Err(Error("source_missing"));
            }
            roots.extend(found.into_iter().map(|(_, p)| p));
        }
        if roots.is_empty() {
            // Not used on this host yet: keep the rule source itself, empty.
            sources.push(source);
            continue;
        }
        let mut ids = Vec::new();
        for root in roots.into_iter().filter(|r| !claimed.contains(r)) {
            let id = derived_id(&source.id, &root, &home);
            if !label(&id) {
                return Err(Error("invalid_source_config"));
            }
            ids.push(id.clone());
            sources.push(Source {
                id,
                adapter: rule.adapter.to_string(),
                paths: vec![root],
            });
        }
        // Model fallbacks for the rule source apply to every root.
        if let Some(ranges) = config.model_fallbacks.remove(&source.id) {
            for id in &ids {
                config.model_fallbacks.insert(id.clone(), ranges.clone());
            }
        }
        // A passthrough scope naming the rule source covers all its roots.
        if let Some(policy) = config.model_name_policy.as_mut() {
            if policy.sources.remove(&source.id).is_some() {
                policy
                    .sources
                    .extend(ids.into_iter().map(|id| (id, Vec::new())));
            }
        }
    }
    config.sources = sources;
    Ok(())
}
