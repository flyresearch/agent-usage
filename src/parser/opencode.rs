use super::{metered::*, *};
use serde_json::json;
use std::path::Path;

fn message(
    out: &mut Parsed,
    a: &ModelResolver<'_>,
    v: &Value,
    row_id: Option<&str>,
    session: Option<&str>,
    v2: bool,
) -> Result<()> {
    match v["role"].as_str() {
        Some("assistant") => (),
        None if v2 => (),
        Some("user") if !v2 => return Ok(()),
        _ => return Err(Error("unsupported_message_role")),
    }
    let Some(id) = text(&v["id"]).or(row_id.filter(|s| !s.is_empty())) else {
        out.coverage.missing_identity_records += 1;
        return Ok(());
    };
    let t = &v["tokens"];
    if t.is_null() {
        if v["error"].is_null() {
            out.coverage.unclassified_usage_records += 1
        } else {
            out.coverage.failed_call_records += 1
        }
        return Ok(());
    }
    let tokens = Tokens {
        input: number(t, "input", true)?,
        output: number(t, "output", true)?,
        reasoning: number(t, "reasoning", false)?,
        cache_read: number(&t["cache"], "read", true)?,
        cache_write: number(&t["cache"], "write", true)?,
    };
    if tokens == Tokens::default() && (!v["error"].is_null() || v["time"]["completed"].is_null()) {
        if !v["error"].is_null() {
            out.coverage.failed_call_records += 1
        } else {
            out.coverage.unclassified_usage_records += 1
        }
        return Ok(());
    }
    unknown_fields(
        t,
        &["input", "output", "reasoning", "cache", "total"],
        &mut out.coverage,
    );
    unknown_fields(&t["cache"], &["read", "write"], &mut out.coverage);
    if t.get("total").is_some() && number(t, "total", true)? != tokens.total()? {
        out.coverage.unsupported_fields += 1;
    }
    let model = text(&v["modelID"]).or_else(|| text(&v["model"]["id"]));
    let provider = text(&v["providerID"]).or_else(|| text(&v["model"]["providerID"]));
    // A row id can change during migration or fork. Require precise timing
    // evidence before linking different ids, never just a matching token total.
    if let (Some(created), Some(completed), Some(model)) = (
        v["time"]["created"].as_u64(),
        v["time"]["completed"].as_u64(),
        model,
    ) {
        if created > 0 && completed >= created && tokens != Tokens::default() {
            let fingerprint = hash(
                json!([created, completed, model, provider, tokens])
                    .to_string()
                    .as_bytes(),
            );
            let scope = hash(
                json!([v2, session.or_else(|| text(&v["sessionID"]))])
                    .to_string()
                    .as_bytes(),
            );
            out.opencode_copies.push(CopyHint {
                fingerprint,
                scope,
                embedded: text(&v["id"]).is_some(),
                index: out.records.len(),
            });
        }
    }
    emit(
        out,
        a,
        json!(["opencode", id]),
        model,
        &v["time"]["created"],
        tokens,
        MessageCount::one(),
    )
}

pub(super) fn legacy(reader: impl BufRead, a: &ModelResolver<'_>) -> Result<Parsed> {
    let v = serde_json::from_reader(reader).map_err(|_| Error("invalid_json"))?;
    let mut out = Parsed::default();
    message(&mut out, a, &v, None, None, false)?;
    Ok(out)
}

pub(crate) fn database(path: &Path, a: &ModelResolver<'_>) -> Result<(Parsed, u64)> {
    let mut db = crate::sqlite::open_readonly(path)?;
    let err = |_: rusqlite::Error| Error("sqlite_read_failed");
    let tx = db.transaction().map_err(err)?;
    let mut out = Parsed::default();
    let mut bytes = 0;
    let mut found = false;
    for (table, v2) in [("message", false), ("session_message", true)] {
        if !tx.table_exists(None, table).map_err(err)? {
            continue;
        }
        found = true;
        let has_session: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name='session_id')",
                [table],
                |row| row.get(0),
            )
            .map_err(err)?;
        let column = if has_session { "session_id" } else { "NULL" };
        let filter = if v2 { " WHERE type='assistant'" } else { "" };
        let sql = format!("SELECT id,data,{column} FROM {table}{filter}");
        let mut stmt = tx
            .prepare(&sql)
            .map_err(|_| Error("unsupported_sqlite_schema"))?;
        let mut rows = stmt.query([]).map_err(err)?;
        while let Some(row) = rows.next().map_err(err)? {
            let id: String = row.get(0).map_err(err)?;
            let data: String = row.get(1).map_err(err)?;
            bytes += data.len() as u64;
            let v = serde_json::from_str(&data).map_err(|_| Error("invalid_sqlite_json"))?;
            let session: Option<String> = row.get(2).map_err(err)?;
            message(&mut out, a, &v, Some(&id), session.as_deref(), v2)?;
        }
    }
    if !found {
        return Err(Error("unsupported_sqlite_schema"));
    }
    Ok((out, bytes))
}

// The cache only stores digests. A scope is a storage generation and session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CopyHint {
    fingerprint: String,
    scope: String,
    embedded: bool,
    index: usize,
}

#[derive(Default)]
struct Copies {
    strong: BTreeSet<String>,
    by_scope: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Default)]
pub(crate) struct History {
    owners: BTreeMap<String, usize>,
    copies: BTreeMap<String, Copies>,
}
impl History {
    pub(crate) fn observe(&mut self, parsed: &Parsed) -> Result<()> {
        for hint in &parsed.opencode_copies {
            let r = parsed
                .records
                .get(hint.index)
                .ok_or(Error("invalid_cache_projection"))?;
            let group = self.copies.entry(hint.fingerprint.clone()).or_default();
            if hint.embedded {
                group.strong.insert(r.key.clone());
            }
            group
                .by_scope
                .entry(hint.scope.clone())
                .or_default()
                .insert(r.key.clone());
        }
        Ok(())
    }

    pub(crate) fn owner(&mut self, key: &str, source: usize) -> usize {
        *self.owners.entry(key.to_owned()).or_insert(source)
    }

    pub(crate) fn reconcile(self, records: &mut BTreeMap<(usize, String), Record>) {
        for group in self.copies.into_values() {
            if group.by_scope.len() < 2 {
                continue;
            }
            // Preserve every explicit identity and at least the largest number
            // of distinct rows seen together in any one session/table.
            let width = group
                .by_scope
                .values()
                .map(BTreeSet::len)
                .max()
                .unwrap_or(0);
            let mut keep = width.saturating_sub(group.strong.len());
            let keys = group
                .by_scope
                .into_values()
                .flatten()
                .collect::<BTreeSet<_>>();
            for key in keys.difference(&group.strong) {
                if keep > 0 {
                    keep -= 1;
                    continue;
                }
                records.remove(&(self.owners[key], key.clone()));
            }
        }
    }
}
