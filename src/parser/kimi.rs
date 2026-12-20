use super::{metered::*, *};
use serde_json::json;

#[derive(Default)]
pub(super) struct Wire {
    ends: BTreeSet<String>,
    billed: BTreeSet<String>,
    steps: BTreeMap<String, Step>,
    prompt: BTreeMap<String, String>,
    totals: BTreeMap<String, Tokens>,
    compactions: BTreeMap<String, bool>,
    v15: bool,
}

// step.end can precede usage.record. Match within this wire only and never
// treat an unpaired step as an additional billable call.
fn mirror_key(v: &Value) -> Option<String> {
    let ids = ["turnId", "requestId", "stepId", "messageId"].map(|k| &v[k]);
    if !ids.iter().any(|id| valid_id(id)) {
        return None;
    }
    Some(hash(
        json!([v["sessionId"], v["agentId"], ids, v["usage"]])
            .to_string()
            .as_bytes(),
    ))
}

fn valid_id(v: &Value) -> bool {
    text(v).is_some() || v.is_u64()
}

fn flat(
    out: &mut Parsed,
    a: &ModelResolver<'_>,
    v: &Value,
    file_key: &str,
    mirrors: &mut Wire,
) -> Result<()> {
    let m = &v["message"];
    let p = &m["payload"];
    let (u, key, model, time, fields) = if m["type"] == "StatusUpdate" {
        if p["token_usage"].is_null() {
            return Ok(());
        }
        let Some(id) = text(&p["message_id"]) else {
            out.coverage.missing_identity_records += 1;
            return Ok(());
        };
        let time = v["timestamp"]
            .as_f64()
            .map(|s| json!((s * 1000.) as i64))
            .unwrap_or_default();
        (
            &p["token_usage"],
            json!(["kimi", id]),
            text(&p["model"]),
            time,
            [
                "input_other",
                "input_cache_read",
                "input_cache_creation",
                "output",
            ],
        )
    } else if v["type"] == "usage.record" {
        if v["usageScope"] != "turn" {
            out.coverage.unclassified_usage_records += 1;
            return Ok(());
        }
        let ids = [
            "eventId",
            "id",
            "messageId",
            "requestId",
            "turnId",
            "stepId",
        ]
        .map(|k| &v[k]);
        if !ids.iter().any(|id| valid_id(id)) && v["time"].is_null() {
            out.coverage.missing_identity_records += 1;
            return Ok(());
        }
        if let Some(key) = mirror_key(v) {
            mirrors.billed.insert(key);
        }
        let scope = if valid_id(&v["sessionId"]) {
            v["sessionId"].clone()
        } else {
            json!(file_key)
        };
        let raw = text(&v["model"]);
        let model = raw.map(|m| {
            if a.aliases.contains_key(m) {
                m
            } else {
                m.strip_prefix("kimi-code/").unwrap_or(m)
            }
        });
        (
            &v["usage"],
            json!(["kimi-code", scope, v["agentId"], ids, v["time"]]),
            model,
            v["time"].clone(),
            [
                "inputOther",
                "inputCacheRead",
                "inputCacheCreation",
                "output",
            ],
        )
    } else {
        if v["type"] == "step.end" && !v["usage"].is_null() {
            if let Some(key) = mirror_key(v) {
                mirrors.ends.insert(key);
            } else {
                out.coverage.unclassified_usage_records += 1;
            }
        } else if !v["usage"].is_null() || !p["token_usage"].is_null() {
            out.coverage.unclassified_usage_records += 1
        }
        return Ok(());
    };
    unknown_fields(u, &fields, &mut out.coverage);
    let t = Tokens {
        input: number(u, fields[0], true)?,
        cache_read: number(u, fields[1], false)?,
        cache_write: number(u, fields[2], false)?,
        output: number(u, "output", true)?,
        reasoning: 0,
    };
    emit(out, a, key, model, &time, t, MessageCount::one())
}

// Kimi Code 2.10 stores usage.record outside the loop event. A fork copies
// the original step UUID and timestamps into another session directory.
struct Step {
    uuid: String,
    calls: Vec<Charge>,
}
struct Charge {
    tokens: Tokens,
    alias: Option<String>,
    time: Value,
}

fn usage(u: &Value, coverage: &mut Coverage) -> Result<Tokens> {
    unknown_fields(
        u,
        &[
            "inputOther",
            "output",
            "inputCacheRead",
            "inputCacheCreation",
        ],
        coverage,
    );
    let t = Tokens {
        input: number(u, "inputOther", true)?,
        output: number(u, "output", true)?,
        cache_read: number(u, "inputCacheRead", false)?,
        cache_write: number(u, "inputCacheCreation", false)?,
        reasoning: 0,
    };
    t.total()?;
    Ok(t)
}

fn link(id: &str, t: Tokens) -> String {
    hash(json!([id, t]).to_string().as_bytes())
}

fn role(agent: &str) -> String {
    if agent == "main" { "main" } else { "subagent" }.into()
}

impl Step {
    fn close(
        self,
        out: &mut Parsed,
        a: &ModelResolver<'_>,
        agent: &str,
        end: Option<&Value>,
    ) -> Result<()> {
        let matching = end.filter(|e| text(&e["uuid"]) == Some(&self.uuid));
        let mirror = matching
            .and_then(|e| e.get("usage"))
            .filter(|u| !u.is_null())
            .map(|u| usage(u, &mut out.coverage))
            .transpose()?;
        if self.calls.is_empty() {
            if matching.is_some_and(|e| {
                matches!(
                    text(&e["finishReason"]),
                    Some("interrupted" | "error" | "aborted")
                )
            }) {
                out.coverage.failed_call_records += 1;
            } else {
                out.coverage.unclassified_usage_records += 1;
            }
            return Ok(());
        }
        let confirmed = self.calls.len() == 1 && Some(self.calls[0].tokens) == mirror;
        if !confirmed {
            out.coverage.unclassified_usage_records += 1;
        }
        for (index, call) in self.calls.into_iter().enumerate() {
            let alias = call.alias.as_deref();
            let actual = matching
                .filter(|_| confirmed)
                .and_then(|e| text(&e["model"]));
            let raw = alias
                .filter(|m| a.aliases.contains_key(*m))
                .or(actual)
                .or(alias);
            emit(
                out,
                a,
                json!(["kimi-step", agent, self.uuid, index]),
                raw,
                &call.time,
                call.tokens,
                MessageCount::one(),
            )?;
            out.records.last_mut().unwrap().execution_role = Some(role(agent));
        }
        Ok(())
    }
}

impl Wire {
    pub(super) fn event(
        &mut self,
        out: &mut Parsed,
        a: &ModelResolver<'_>,
        v: &Value,
        file_key: &str,
    ) -> Result<()> {
        let ty = text(&v["type"]).unwrap_or_default();
        if ty == "metadata" {
            self.v15 = v["protocol_version"] == "1.5";
        }
        let agent = text(&v["agentId"]).unwrap_or_default();
        if ty == "subagent.completed" && !v["usage"].is_null() {
            let totals = usage(&v["usage"], &mut out.coverage)?;
            if let Some(child) = text(&v["subagentId"]) {
                out.kimi_summaries.insert(link(child, totals));
            } else {
                out.coverage.missing_identity_records += 1;
            }
            return Ok(());
        }
        if agent.is_empty() {
            return flat(out, a, v, file_key, self);
        }
        match ty {
            "turn.prompt" => {
                if let Some(id) = text(&v["promptId"]) {
                    self.prompt.insert(agent.into(), id.into());
                } else {
                    self.prompt.remove(agent);
                }
            }
            "context.append_loop_event" => {
                let e = &v["event"];
                match text(&e["type"]) {
                    Some("step.begin") => {
                        if let Some(old) = self.steps.remove(agent) {
                            old.close(out, a, agent, None)?;
                        }
                        if let Some(uuid) = text(&e["uuid"]) {
                            self.steps.insert(
                                agent.into(),
                                Step {
                                    uuid: uuid.into(),
                                    calls: vec![],
                                },
                            );
                        } else {
                            out.coverage.missing_identity_records += 1;
                        }
                    }
                    Some("step.end") => {
                        if let Some(step) = self.steps.remove(agent) {
                            step.close(out, a, agent, Some(e))?;
                        } else {
                            out.coverage.unclassified_usage_records += 1;
                        }
                    }
                    _ => {}
                }
            }
            "full_compaction.begin" => {
                self.compactions.insert(agent.into(), false);
            }
            "full_compaction.complete" | "full_compaction.cancel" => {
                if self.compactions.remove(agent) != Some(true) {
                    if ty == "full_compaction.cancel" {
                        out.coverage.failed_call_records += 1;
                    } else {
                        out.coverage.unclassified_usage_records += 1;
                    }
                }
            }
            "usage.record" => {
                let scope = &v["usageScope"];
                if scope == "turn" && self.steps.contains_key(agent) {
                    let t = usage(&v["usage"], &mut out.coverage)?;
                    self.steps.get_mut(agent).unwrap().calls.push(Charge {
                        tokens: t,
                        alias: text(&v["model"]).map(str::to_string),
                        time: v["time"].clone(),
                    });
                    self.add(agent, t)?;
                } else if self.v15 && (scope == "session" || scope == "prediction") {
                    // In wire 1.5 these are per-request operations, not a cumulative total.
                    let t = usage(&v["usage"], &mut out.coverage)?;
                    if !v["time"].is_i64() {
                        out.coverage.missing_identity_records += 1;
                        return Ok(());
                    }
                    if scope == "session" {
                        if let Some(seen) = self.compactions.get_mut(agent) {
                            *seen = true;
                        }
                    }
                    let prompt = self
                        .prompt
                        .get(agent)
                        .map(String::as_str)
                        .unwrap_or(file_key);
                    let key = json!([
                        "kimi-operation",
                        prompt,
                        agent,
                        scope,
                        v["time"],
                        v["requestId"],
                        v["eventId"]
                    ]);
                    emit(
                        out,
                        a,
                        key,
                        text(&v["model"]),
                        &v["time"],
                        t,
                        MessageCount::one(),
                    )?;
                    let r = out.records.last_mut().unwrap();
                    r.execution_role = Some(role(agent));
                    r.usage_kind = Some("auxiliary".into());
                    out.coverage.auxiliary_usage_records += 1;
                    self.add(agent, t)?;
                } else {
                    flat(out, a, v, file_key, self)?;
                }
            }
            _ => flat(out, a, v, file_key, self)?,
        }
        Ok(())
    }
    fn add(&mut self, agent: &str, t: Tokens) -> Result<()> {
        if agent != "main" {
            let total = self.totals.entry(agent.into()).or_default();
            *total = total.checked_add(t)?;
        }
        Ok(())
    }
    pub(super) fn finish(self, out: &mut Parsed, a: &ModelResolver<'_>) -> Result<()> {
        out.coverage.unclassified_usage_records +=
            self.ends.difference(&self.billed).count() as u64;
        if !self.steps.is_empty() || !self.compactions.is_empty() {
            out.coverage.pending_files = 1;
        }
        for (agent, step) in self.steps {
            step.close(out, a, &agent, None)?;
        }
        for (agent, t) in self.totals {
            out.kimi_children.insert(link(&agent, t));
        }
        Ok(())
    }
}
