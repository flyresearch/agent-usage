use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const PARSER_VERSION: &str = "r30";
pub type Result<T> = std::result::Result<T, Error>;

// Static error codes only: never expose a serde/io error or source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error(pub &'static str);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone)]
pub struct CollectionFailure {
    pub error: Error,
    pub source_id: Option<String>,
}
impl From<Error> for CollectionFailure {
    fn from(error: Error) -> Self {
        Self {
            error,
            source_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    pub host_id: String,
    pub sources: Vec<Source>,
    #[serde(default)]
    pub model_aliases: BTreeMap<String, String>,
    #[serde(
        default,
        skip_serializing_if = "no_model_policy",
        deserialize_with = "policy_present"
    )]
    pub model_name_policy: Option<ModelNamePolicy>,
    /// Per source: the model to report, by collector day, for records whose
    /// log carries no usable model name. Never overrides a logged model.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_fallbacks: BTreeMap<String, Vec<ModelFallback>>,
}
/// `from` is inclusive and `until` exclusive, both `YYYY-MM-DD` in the
/// collector's reporting day; an omitted bound is open.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelFallback {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    pub model: String,
}
impl ModelFallback {
    fn covers(&self, day: &str) -> bool {
        self.from.as_deref().is_none_or(|f| f <= day)
            && self.until.as_deref().is_none_or(|u| day < u)
    }
}
fn fallback_day(s: &Option<String>) -> bool {
    s.as_deref().is_none_or(|d| {
        chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
            .is_ok_and(|v| v.format("%Y-%m-%d").to_string() == d)
    })
}
fn no_model_policy(policy: &Option<ModelNamePolicy>) -> bool {
    policy.as_ref().is_none_or(ModelNamePolicy::retired)
}
fn policy_present<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<ModelNamePolicy>, D::Error> {
    let policy = ModelNamePolicy::deserialize(d)?;
    // Retired prefix filters have the same identity as an omitted policy.
    Ok((!policy.retired()).then_some(policy))
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelNamePolicy {
    pub mode: String,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "unique_sources"
    )]
    pub sources: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strip_prefixes: Vec<String>,
}
impl ModelNamePolicy {
    fn retired(&self) -> bool {
        self.mode == "pattern"
    }
}
fn unique_sources<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeMap<String, Vec<String>>, D::Error> {
    use serde::de::{Error as _, MapAccess, Visitor};
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = BTreeMap<String, Vec<String>>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("unique sources")
        }
        fn visit_map<M: MapAccess<'de>>(
            self,
            mut m: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut out = BTreeMap::new();
            while let Some((k, v)) = m.next_entry()? {
                if out.insert(k, v).is_some() {
                    return Err(M::Error::custom("duplicate source"));
                }
            }
            Ok(out)
        }
    }
    d.deserialize_map(V)
}
impl Config {
    pub fn validate_policy(&self) -> Result<()> {
        if self.model_aliases.values().any(|s| !label(s)) {
            return Err(Error("invalid_config"));
        }
        for (id, ranges) in &self.model_fallbacks {
            if !self.sources.iter().any(|s| &s.id == id) || ranges.is_empty() {
                return Err(Error("invalid_config"));
            }
            for (i, r) in ranges.iter().enumerate() {
                let ordered = match (&r.from, &r.until) {
                    (Some(f), Some(u)) => f < u,
                    _ => true,
                };
                // Ranges are listed in order and do not overlap.
                let after = i == 0
                    || match (&ranges[i - 1].until, &r.from) {
                        (Some(u), Some(f)) => u <= f,
                        _ => false,
                    };
                if !ordered
                    || !after
                    || !fallback_day(&r.from)
                    || !fallback_day(&r.until)
                    || !label(&r.model)
                    || r.model == "unknown"
                {
                    return Err(Error("invalid_config"));
                }
            }
        }
        if let Some(p) = self.model_name_policy.as_ref().filter(|p| !p.retired()) {
            match p.mode.as_str() {
                "explicit" => {
                    if !p.sources.is_empty() || !p.strip_prefixes.is_empty() {
                        return Err(Error("invalid_config"));
                    }
                }
                "passthrough" => {
                    if p.sources.len() > 64 || p.strip_prefixes.len() > 64 {
                        return Err(Error("invalid_config"));
                    }
                    // Validate the whole namespace with a minimal model suffix.
                    for (i, prefix) in p.strip_prefixes.iter().enumerate() {
                        let provider = prefix.strip_suffix('/').ok_or(Error("invalid_config"))?;
                        if provider.contains(['/', ':'])
                            || !model_id(&format!("{prefix}x"))
                            || p.strip_prefixes[..i].contains(prefix)
                        {
                            return Err(Error("invalid_config"));
                        }
                    }
                    for (id, values) in &p.sources {
                        if !self.sources.iter().any(|s| &s.id == id) || !values.is_empty() {
                            return Err(Error("invalid_config"));
                        }
                    }
                }
                _ => return Err(Error("invalid_config")),
            }
        }
        Ok(())
    }
    pub fn resolver<'a>(&'a self, source: &str) -> ModelResolver<'a> {
        let policy = self.model_name_policy.as_ref().filter(|p| !p.retired());
        let passthrough = policy.is_none_or(|p| {
            p.mode == "passthrough" && (p.sources.is_empty() || p.sources.contains_key(source))
        });
        ModelResolver {
            aliases: &self.model_aliases,
            strip_prefixes: policy.map_or(&[], |p| p.strip_prefixes.as_slice()),
            passthrough,
            fallbacks: self.model_fallbacks.get(source).map_or(&[], Vec::as_slice),
        }
    }
}
pub struct ModelResolver<'a> {
    pub aliases: &'a BTreeMap<String, String>,
    pub passthrough: bool,
    strip_prefixes: &'a [String],
    pub fallbacks: &'a [ModelFallback],
}
impl<'a> ModelResolver<'a> {
    pub fn default_for(aliases: &'a BTreeMap<String, String>) -> Self {
        Self {
            aliases,
            passthrough: true,
            strip_prefixes: &[],
            fallbacks: &[],
        }
    }
    /// The configured model for a record without a usable model name.
    pub fn fallback(&self, day: &str) -> Option<&'a str> {
        self.fallbacks
            .iter()
            .find(|r| r.covers(day))
            .map(|r| r.model.as_str())
    }
}
impl ModelResolver<'_> {
    pub fn automatic(&self, s: &str) -> bool {
        self.passthrough && s != "unknown" && model_id(s)
    }
    pub fn get<'a>(&'a self, raw: &'a str) -> Option<&'a str> {
        self.resolve(raw).filter(|name| *name != "unknown")
    }

    fn resolve<'a>(&'a self, raw: &'a str) -> Option<&'a str> {
        if let Some(alias) = self.aliases.get(raw) {
            return Some(alias);
        }
        if !self.automatic(raw) {
            return None;
        }
        for prefix in self.strip_prefixes {
            if let Some(name) = raw.strip_prefix(prefix) {
                // Honor redactions on the unwrapped ID without recursively stripping.
                if !self.automatic(name) {
                    return None;
                }
                return Some(self.aliases.get(name).map_or(name, String::as_str));
            }
        }
        Some(raw)
    }

    pub fn permits(&self, name: &str) -> bool {
        name == "unknown"
            || self.aliases.values().any(|v| v == name)
            || self.fallbacks.iter().any(|r| r.model == name)
            || self.automatic(name)
    }
}
/// One collection shares the alias table and prefix list. Only passthrough
/// sources may use the wrapped aliases and verified automatic projections.
#[derive(Default)]
pub(crate) struct ModelProjections<'a> {
    exact: BTreeMap<String, &'a str>,
    wrapped: BTreeMap<String, &'a str>,
    automatic: BTreeMap<String, String>,
}

impl<'a> ModelProjections<'a> {
    pub fn new(config: &'a Config) -> Self {
        let mut index = Self::default();
        let policy = config
            .model_name_policy
            .as_ref()
            .filter(|p| p.mode == "passthrough");
        for (raw, label) in &config.model_aliases {
            index.exact.insert(hash(raw.as_bytes()), label);
            if let Some(policy) = policy.filter(|_| raw != "unknown" && model_id(raw)) {
                for prefix in &policy.strip_prefixes {
                    let wrapped = format!("{prefix}{raw}");
                    if model_id(&wrapped) {
                        index.wrapped.insert(hash(wrapped.as_bytes()), label);
                    }
                }
            }
        }
        index
    }

    pub fn alias(&self, resolver: &ModelResolver<'_>, key: &str) -> Option<&'a str> {
        self.exact
            .get(key)
            .or_else(|| {
                if resolver.passthrough {
                    self.wrapped.get(key)
                } else {
                    None
                }
            })
            .copied()
    }

    pub fn valid(&mut self, resolver: &ModelResolver<'_>, name: &str, key: &str) -> bool {
        if let Some(alias) = self.alias(resolver, key) {
            // An absent model and an empty model share the empty-string digest.
            return name == alias || (name == "unknown" && key == hash(b""));
        }
        if name == "unknown" {
            return true;
        }
        if !resolver.passthrough {
            return false;
        }
        if let Some(verified) = self.automatic.get(key) {
            return verified == name;
        }
        if !resolver.automatic(name) {
            return false;
        }
        let valid = if key == hash(name.as_bytes()) {
            resolver.get(name) == Some(name)
        } else {
            resolver.strip_prefixes.iter().any(|prefix| {
                let raw = format!("{prefix}{name}");
                key == hash(raw.as_bytes()) && resolver.get(&raw) == Some(name)
            })
        };
        if valid {
            self.automatic.insert(key.to_owned(), name.to_owned());
        }
        valid
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub id: String,
    pub adapter: String,
    pub paths: Vec<PathBuf>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    pub reasoning: u64,
}
impl Tokens {
    pub fn array(self) -> [u64; 5] {
        [
            self.input,
            self.cache_read,
            self.cache_write,
            self.output,
            self.reasoning,
        ]
    }
    pub fn from_array(a: [u64; 5]) -> Self {
        Self {
            input: a[0],
            cache_read: a[1],
            cache_write: a[2],
            output: a[3],
            reasoning: a[4],
        }
    }
    pub fn checked_add(self, other: Self) -> Result<Self> {
        let mut a = self.array();
        for (x, y) in a.iter_mut().zip(other.array()) {
            *x = x.checked_add(y).ok_or(Error("token_overflow"))?;
        }
        let result = Self::from_array(a);
        result.total()?;
        Ok(result)
    }
    pub fn total(self) -> Result<u64> {
        self.array()
            .into_iter()
            .try_fold(0u64, |a, b| a.checked_add(b).ok_or(Error("token_overflow")))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Coverage {
    pub input_reclassifications: u64,
    pub deduplicated_symlink_files: u64,
    pub runtime_usage_records: u64,
    pub missing_backend_threads: u64,
    pub auxiliary_usage_records: u64,
    pub residual_usage_records: u64,
    pub negative_residual_records: u64,
    pub orphan_usage_records: u64,
    pub unclassified_usage_records: u64,
    pub missing_identity_records: u64,
    pub ambiguous_time_records: u64,
    pub invalid_cache_ttl_records: u64,
    pub unmetered_files: u64,
    pub unclassified_fork_prefix_records: u64,
    pub response_usage_records: u64,
    pub mirrored_usage_records: u64,
    pub context_estimate_records: u64,
    pub usage_records: u64,
    pub pending_files: u64,
    pub unknown_total_carry: u64,
    pub missing_time_records: u64,
    pub unknown_model_records: u64,
    pub unsupported_fields: u64,
    /// Records of an unrecognized type that carry no usage-like key.
    pub unknown_type_records: u64,
    pub counter_resets: u64,
    /// Calls the agent recorded as failed or interrupted without any usage;
    /// their token cost (possibly nonzero for a partial stream) is unknown.
    pub failed_call_records: u64,
    /// Cumulative counters proven to restart at a call (new total == that
    /// call's usage, never seen before): billed exactly, informational only.
    pub counter_restarts: u64,
    pub streaming_regressions: u64,
    pub unallocated_tokens: u64,
}
/// Count of deduplicated assistant responses with metered usage, not turns or log lines.
/// Legacy snapshots and aggregate-only records have unknown coverage.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageCount {
    pub known: u64,
    pub complete: bool,
}
impl MessageCount {
    pub fn one() -> Self {
        Self {
            known: 1,
            complete: true,
        }
    }
    pub fn checked_add(self, other: Self) -> Result<Self> {
        Ok(Self {
            known: self
                .known
                .checked_add(other.known)
                .ok_or(Error("message_count_overflow"))?,
            complete: self.complete && other.complete,
        })
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageInterval {
    pub start: Option<String>,
    pub end: Option<String>,
}
impl UsageInterval {
    pub fn merge(&mut self, other: &Self) {
        self.start = self.start.as_ref().zip(other.start.as_ref()).map(|(a, b)| {
            if chrono::DateTime::parse_from_rfc3339(a).ok()
                <= chrono::DateTime::parse_from_rfc3339(b).ok()
            {
                a.clone()
            } else {
                b.clone()
            }
        });
        self.end = self.end.as_ref().zip(other.end.as_ref()).map(|(a, b)| {
            if chrono::DateTime::parse_from_rfc3339(a).ok()
                >= chrono::DateTime::parse_from_rfc3339(b).ok()
            {
                a.clone()
            } else {
                b.clone()
            }
        });
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    #[serde(default)]
    pub messages: MessageCount,
    pub source_id: String,
    pub agent: String,
    pub model: String,
    pub day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hour: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_role: Option<String>,
    pub time_basis: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<UsageInterval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub tokens: Tokens,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceStatus {
    pub source_id: String,
    pub status: String,
    pub files: u64,
    pub cache_hits: u64,
    pub bytes_read: u64,
    pub coverage: Coverage,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityBucket {
    pub timestamp: i64,
    pub agent: String,
    pub tokens: u64,
    pub messages: MessageCount,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentActivity {
    pub as_of: i64,
    pub window_seconds: u64,
    pub coverage_complete: bool,
    pub unlocated_records: u64,
    pub future_records: u64,
    pub unsupported_sources: Vec<String>,
    pub buckets: Vec<ActivityBucket>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    /// Elapsed source-local time since generation. Absent on a new scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse_age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_activity: Option<RecentActivity>,
    pub schema_version: u32,
    pub collector_version: String,
    pub parser_version: String,
    pub host_id: String,
    pub configuration_fingerprint: String,
    pub generated_at: String,
    pub timezone: String,
    pub complete: bool,
    pub coverage_complete: bool,
    pub sources: Vec<SourceStatus>,
    pub rows: Vec<Row>,
    pub totals: Tokens,
    pub cost: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sqlite_version: Option<String>,
}

/// A model can have a provider namespace and version tags. Keep other
/// protocol labels (especially host/source ids) on the narrower grammar.
pub fn model_id(s: &str) -> bool {
    if label(s) {
        return true;
    }
    if s.is_empty() || s.len() > 192 || s.contains(":/") {
        return false;
    }
    s.split(['/', ':']).all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
    })
}

pub fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
pub fn hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
