//! Read-only discovery of known standard local agent usage paths.
//!
//! Discovery never reads credentials, session bodies, or arbitrary HOME trees,
//! and never mutates configuration. Callers review and persist explicit paths.

use crate::{Error, Result, Source};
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
        rel_paths: &[".pi/agent/sessions"],
        env_dirs: &[("PI_CODING_AGENT_DIR", "sessions")],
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
        let mut raw_candidates = Vec::new();
        if include_env {
            for (var, suffix) in spec.env_dirs {
                if let Some(val) = env::var_os(var).filter(|v| !v.is_empty()) {
                    let base = PathBuf::from(val);
                    if base.is_absolute() {
                        raw_candidates.push(base.join(suffix));
                    }
                }
            }
        }
        for rel in spec.rel_paths {
            raw_candidates.push(home.join(rel));
        }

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
