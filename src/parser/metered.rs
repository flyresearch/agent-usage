use super::*;

// Store only the normalized projection. Identity components never leave the parser.
pub(super) fn emit(
    out: &mut Parsed,
    aliases: &ModelResolver<'_>,
    identity: Value,
    raw: Option<&str>,
    time: &Value,
    tokens: Tokens,
    messages: MessageCount,
) -> Result<()> {
    tokens.total()?;
    let event_time = event_second(time);
    let date = event_time
        .and_then(|s| DateTime::from_timestamp(s, 0))
        .map(|t| {
            t.with_timezone(&FixedOffset::east_opt(28800).unwrap())
                .format("%Y-%m-%d")
                .to_string()
        });
    if date.is_none() {
        out.coverage.missing_time_records += 1;
    }
    out.coverage.usage_records += 1;
    out.records.push(Record {
        event_time,
        messages,
        key: hash(identity.to_string().as_bytes()),
        model: model(raw, aliases, &mut out.coverage),
        model_key: hash(raw.unwrap_or_default().as_bytes()),
        day: date,
        hour: event_hour(time),
        tokens,
        codex_response_model: false,
        message_key: None,
        request_present: false,
        cache_write_uncertain: false,
        claude_usage_stage: 0,
        execution_role: None,
        interval: None,
        time_basis: None,
        usage_kind: None,
        backend: None,
        provider: None,
    });
    Ok(())
}

pub(super) fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
