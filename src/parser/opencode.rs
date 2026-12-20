use super::{metered::*, *};
use serde_json::json;
use std::path::Path;

fn message(
    out: &mut Parsed,
    a: &ModelResolver<'_>,
    v: &Value,
    row_id: Option<&str>,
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
    emit(
        out,
        a,
        json!(["opencode", id]),
        text(&v["modelID"]).or_else(|| text(&v["model"]["id"])),
        &v["time"]["created"],
        tokens,
        MessageCount::one(),
    )
}

pub(super) fn legacy(reader: impl BufRead, a: &ModelResolver<'_>) -> Result<Parsed> {
    let v = serde_json::from_reader(reader).map_err(|_| Error("invalid_json"))?;
    let mut out = Parsed::default();
    message(&mut out, a, &v, None, false)?;
    Ok(out)
}

pub(crate) fn database(path: &Path, a: &ModelResolver<'_>) -> Result<(Parsed, u64)> {
    let mut db = crate::sqlite::open_readonly(path)?;
    let err = |_: rusqlite::Error| Error("sqlite_read_failed");
    let tx = db.transaction().map_err(err)?;
    let mut out = Parsed::default();
    let mut bytes = 0;
    let mut found = false;
    for (table, sql, v2) in [
        ("message", "SELECT id,data FROM message", false),
        (
            "session_message",
            "SELECT id,data FROM session_message WHERE type='assistant'",
            true,
        ),
    ] {
        if !tx.table_exists(None, table).map_err(err)? {
            continue;
        }
        found = true;
        let mut stmt = tx
            .prepare(sql)
            .map_err(|_| Error("unsupported_sqlite_schema"))?;
        let mut rows = stmt.query([]).map_err(err)?;
        while let Some(row) = rows.next().map_err(err)? {
            let id: String = row.get(0).map_err(err)?;
            let data: String = row.get(1).map_err(err)?;
            bytes += data.len() as u64;
            let v = serde_json::from_str(&data).map_err(|_| Error("invalid_sqlite_json"))?;
            message(&mut out, a, &v, Some(&id), v2)?;
        }
    }
    if !found {
        return Err(Error("unsupported_sqlite_schema"));
    }
    Ok((out, bytes))
}
