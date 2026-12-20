use super::{metered::*, *};
use serde_json::json;

pub(super) fn ide(
    out: &mut Parsed,
    a: &ModelResolver<'_>,
    v: &Value,
    models: &mut BTreeMap<String, String>,
) -> Result<()> {
    let session = text(&v["sessionId"]);
    if v["type"] == "session_meta" {
        if let (Some(id), Some(m)) = (session, text(&v["modelId"])) {
            models.insert(id.into(), m.into());
        }
        return Ok(());
    }
    if v["type"] != "usage" {
        out.coverage.unknown_type_records += 1;
        return Ok(());
    }
    let Some(id) = text(&v["responseId"]) else {
        out.coverage.missing_identity_records += 1;
        return Ok(());
    };
    let model =
        text(&v["modelId"]).or_else(|| session.and_then(|s| models.get(s).map(String::as_str)));
    let t = Tokens {
        input: number(v, "input", true)?,
        output: number(v, "output", true)?,
        cache_read: number(v, "cacheRead", false)?,
        cache_write: number(v, "cacheWrite", false)?,
        reasoning: number(v, "reasoning", false)?,
    };
    emit(
        out,
        a,
        json!(["antigravity", id]),
        model,
        &v["timestamp"],
        t,
        MessageCount::one(),
    )
}

fn unsigned(v: &Value) -> Result<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .ok_or(Error("invalid_token_field"))
}
pub(super) fn copilot(out: &mut Parsed, a: &ModelResolver<'_>, v: &Value) -> Result<()> {
    let u = &v["attributes"];
    // Ignore log and invoke_agent mirrors. Only completed chat spans are counted.
    // VS Code emits raw OpenTelemetry spans without the CLI wrapper.
    let vscode = v.get("type").is_none()
        && v["kind"] == 2
        && (v["resource"]["attributes"]["service.name"] == "copilot-chat"
            || v["instrumentationScope"]["name"] == "copilot-chat");
    if (v["type"] != "span" && !vscode) || u["gen_ai.operation.name"] != "chat" {
        return Ok(());
    }
    let (Some(trace), Some(span)) = (text(&v["traceId"]), text(&v["spanId"])) else {
        out.coverage.missing_identity_records += 1;
        return Ok(());
    };
    let time = match &v["endTime"] {
        Value::Array(t) if t.len() == 2 => json!(unsigned(&t[0])?
            .checked_mul(1000)
            .ok_or(Error("invalid_token_field"))?),
        Value::Null => {
            out.coverage.pending_files = 1;
            return Ok(());
        }
        t => t.clone(),
    };
    if u["gen_ai.usage.input_tokens"].is_null() || u["gen_ai.usage.output_tokens"].is_null() {
        out.coverage.unclassified_usage_records += 1;
        return Ok(());
    }
    let mut fields = BTreeSet::new();
    let mut count = |names: &[&str]| -> Result<u64> {
        let mut n = None;
        for name in names {
            fields.insert(name.to_string());
            if let Some(v) = u.get(name) {
                let value = unsigned(v)?;
                if n.replace(value).is_some_and(|old| old != value) {
                    return Err(Error("invalid_token_field"));
                }
            }
        }
        Ok(n.unwrap_or(0))
    };
    let read = count(&[
        "gen_ai.usage.cache_read.input_tokens",
        "gen_ai.usage.cache_read_input_tokens",
    ])?;
    let write = count(&[
        "gen_ai.usage.cache_write.input_tokens",
        "gen_ai.usage.cache_creation.input_tokens",
        "gen_ai.usage.cache_write_input_tokens",
        "gen_ai.usage.cache_creation_input_tokens",
    ])?;
    let reasoning = count(&[
        "gen_ai.usage.reasoning.output_tokens",
        "gen_ai.usage.reasoning_tokens",
    ])?;
    let input = count(&["gen_ai.usage.input_tokens"])?
        .checked_sub(read)
        .and_then(|n| n.checked_sub(write))
        .ok_or(Error("invalid_token_field"))?;
    let output = count(&["gen_ai.usage.output_tokens"])?
        .checked_sub(reasoning)
        .ok_or(Error("invalid_token_field"))?;
    if u.as_object().is_some_and(|attrs| {
        attrs
            .keys()
            .any(|k| k.starts_with("gen_ai.usage.") && !fields.contains(k))
    }) {
        out.coverage.unsupported_fields += 1
    }
    let model = text(&u["gen_ai.response.model"]).or_else(|| text(&u["gen_ai.request.model"]));
    emit(
        out,
        a,
        json!(["copilot", trace, span]),
        model,
        &time,
        Tokens::from_array([input, read, write, output, reasoning]),
        MessageCount::one(),
    )
}

// Cursor dashboard exports have no reliable request id. Accept one file per
// source and preserve identical rows rather than guessing at their identity.
pub(super) fn cursor(mut reader: impl BufRead, a: &ModelResolver<'_>) -> Result<Parsed> {
    let mut out = Parsed::default();
    while reader
        .fill_buf()
        .map_err(|_| Error("source_unreadable"))?
        .first()
        .is_some_and(u8::is_ascii_whitespace)
    {
        reader.consume(1)
    }
    if reader
        .fill_buf()
        .map_err(|_| Error("source_unreadable"))?
        .first()
        == Some(&b'{')
    {
        let v: Value = serde_json::from_reader(reader).map_err(|_| Error("invalid_json"))?;
        if v.get("partial").is_some_and(|p| p != false) {
            out.coverage.unclassified_usage_records += 1
        }
        for (i, row) in v["usageEventsDisplay"]
            .as_array()
            .ok_or(Error("invalid_json"))?
            .iter()
            .enumerate()
        {
            let u = &row["tokenUsage"];
            if u.is_null() {
                out.coverage.unclassified_usage_records += 1;
                continue;
            }
            let t = Tokens {
                input: unsigned(&u["inputTokens"])?,
                output: unsigned(&u["outputTokens"])?,
                cache_read: u
                    .get("cacheReadTokens")
                    .map(unsigned)
                    .transpose()?
                    .unwrap_or(0),
                cache_write: u
                    .get("cacheWriteTokens")
                    .map(unsigned)
                    .transpose()?
                    .unwrap_or(0),
                reasoning: 0,
            };
            let time = if let Ok(ms) = unsigned(&row["timestamp"]) {
                json!(ms)
            } else {
                row["timestamp"].clone()
            };
            emit(
                &mut out,
                a,
                json!(["cursor", i]),
                text(&row["model"]),
                &time,
                t,
                MessageCount::default(),
            )?;
        }
    } else {
        let mut csv = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_reader(reader);
        let err = |_: csv::Error| Error("invalid_cursor_csv");
        let header = csv.headers().map_err(err)?;
        let index = |name: &str| {
            header
                .iter()
                .position(|s| s == name)
                .ok_or(Error("invalid_cursor_csv"))
        };
        let date = index("Date")?;
        let model = index("Model")?;
        let cols = [
            index("Input (w/o Cache Write)")?,
            index("Cache Read")?,
            index("Input (w/ Cache Write)")?,
            index("Output Tokens")?,
        ];
        let total = index("Total Tokens")?;
        for (i, record) in csv.records().enumerate() {
            let row = record.map_err(err)?;
            let n = |k: usize| {
                row[k]
                    .parse::<u64>()
                    .map_err(|_| Error("invalid_token_field"))
            };
            let t = Tokens::from_array([n(cols[0])?, n(cols[1])?, n(cols[2])?, n(cols[3])?, 0]);
            if t.total()? != n(total)? {
                return Err(Error("invalid_token_field"));
            }
            emit(
                &mut out,
                a,
                json!(["cursor", i]),
                row.get(model),
                &json!(&row[date]),
                t,
                MessageCount::default(),
            )?;
        }
    }
    if out.records.is_empty() {
        out.coverage.unmetered_files = 1
    }
    Ok(out)
}
