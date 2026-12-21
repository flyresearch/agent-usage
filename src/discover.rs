//! Read-only discovery of known standard local agent usage paths.
//!
//! Discovery never reads credentials, session bodies, or arbitrary HOME trees,
//! and never mutates configuration. Callers review and persist explicit paths.

use crate::{Config, Error, Result, Source};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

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
        id: "codex",
        adapter: "codex-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".codex/sessions"],
        env_dirs: &[("CODEX_HOME", "sessions")],
    },
    CandidateSpec {
        // codex-magpie runs Codex with its own CODEX_HOME under the data dir.
        id: "codex-magpie",
        adapter: "codex-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".local/share/codex-magpie/codex/sessions"],
        env_dirs: &[],
    },
    CandidateSpec {
        id: "claude",
        adapter: "claude-jsonl",
        kind: EntryKind::Directory,
        rel_paths: &[".claude/projects", ".config/claude/projects"],
        env_dirs: &[
            ("CLAUDE_CONFIG_DIR", "projects"),
            ("XDG_CONFIG_HOME", "claude/projects"),
        ],
    },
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
pub(crate) fn resolve_sources(config: &Config, active: &mut Option<String>) -> Result<Config> {
    let mut resolved = config.clone();
    for source in &mut resolved.sources {
        let (ids, parser_adapter): (&[&str], Option<&str>) = match source.adapter.as_str() {
            "pi-auto" => (&["pi"], None),
            "kimi-auto" => (&["kimi"], None),
            "opencode-auto" => (&["opencode", "opencode-legacy"], None),
            // Plain Codex rollouts in a separate CODEX_HOME keep Codex semantics.
            "codex-magpie-auto" => (&["codex-magpie"], Some("codex-jsonl")),
            _ => continue,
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
        if source.paths.is_empty() {
            return Err(Error("source_missing"));
        }
        if let Some(adapter) = parser_adapter {
            source.adapter = adapter.to_string();
        }
    }
    *active = None;
    Ok(resolved)
}

/// Discover existing standard local agent log directories and databases under `home`.
/// When `include_env` is true, also checks well-known explicit override env vars
/// (`CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `XDG_CONFIG_HOME`).
pub fn discover_in_home(home: &Path, include_env: bool) -> Result<DiscoveryReport> {
    if !home.is_absolute() || !home.is_dir() {
        return Err(Error("invalid_home_directory"));
    }

    let mut claimed_roots: Vec<PathBuf> = Vec::new();
    let mut sources = Vec::new();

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
            "Discovery inspects only known standard local locations; review paths before saving explicit configuration.".to_string(),
        ],
    })
}

fn overlaps_any(candidate: &Path, existing: &[PathBuf]) -> bool {
    existing
        .iter()
        .any(|prev| candidate == prev || candidate.starts_with(prev) || prev.starts_with(candidate))
}
