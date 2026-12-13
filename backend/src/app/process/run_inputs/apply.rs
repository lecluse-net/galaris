use super::*;
use sha2::{Digest, Sha256};
use std::fmt::Write;

// Match the existing human_start receipt, including json.dumps' default
// spacing and escaped UTF-16. Duplicate releases must never enqueue again.
pub(super) fn receipt(input: &Contribution, user: i32) -> Value {
    let mut values = Value::Object(input.values.clone());
    values.sort_all_objects();
    let mut text = String::new();
    let (mut quoted, mut escaped) = (false, false);
    for c in values.to_string().chars() {
        match c {
            '"' if !escaped => {
                quoted = !quoted;
                text.push(c);
            }
            ',' | ':' if !quoted => {
                text.push(c);
                text.push(' ');
            }
            '\u{7f}'..=char::MAX => {
                for code in c.encode_utf16(&mut [0; 2]) {
                    write!(text, "\\u{code:04x}").unwrap();
                }
            }
            _ => text.push(c),
        }
        escaped = quoted && c == '\\' && !escaped;
    }
    json!({"revision":input.expected_revision,"actor":user,"digest":hex::encode(Sha256::digest(text))})
}

fn normalized(variable: &Value, raw: &Value, stored: bool) -> Result<Value, ApiError> {
    let value = if stored || raw.is_object() {
        raw.clone()
    } else {
        json!({"type":variable["type"],"value":raw})
    };
    let mut declaration = variable.clone();
    declaration["default"] = value.clone();
    if value["value"].as_str().is_some_and(|s| s.contains('\0'))
        || !matches!(
            variable["type"].as_str(),
            Some("int" | "string" | "bool" | "File")
        )
        || !call_profile::declarations(&[declaration])
    {
        return Err(bad("Process input has an invalid typed value"));
    }
    Ok(value)
}

async fn resource(
    tx: &mut Tx<'_>,
    id: Uuid,
    variable: &Value,
    value: &Value,
) -> Result<Option<Value>, ApiError> {
    if variable["type"] != "File" || value["value"].is_null() {
        return Ok(None);
    }
    let uri = value["value"].as_str().ok_or_else(unsupported)?;
    let (media, hash) = attachment(tx, id, uri)
        .await?
        .ok_or_else(|| bad("A current run attachment is required"))?;
    if !media_matches(variable, &media) {
        return Err(bad("Unexpected input media type"));
    }
    Ok(Some(json!({"reference":uri,"checksum":hash})))
}

impl Draft {
    pub(super) async fn apply(
        mut self,
        tx: &mut Tx<'_>,
        actor: &Actor,
        patch: Map<String, Value>,
        receipt: Option<Value>,
    ) -> Result<Value, ApiError> {
        let run = &mut self.run;
        if patch.keys().any(|name| !self.names.contains(name)) {
            return Err(bad("Process input contains an undeclared variable"));
        }
        let mut selected = Map::new();
        let mut data = Map::new();
        let mut origins = Map::new();
        let preparation = &mut run.engine_metadata["input_preparation"];
        let previous = preparation["issues"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let mut issues = previous.clone();
        issues.retain(|name, _| self.names.contains(name) && !patch.contains_key(name));
        let now = chrono::Utc::now();
        for variable in &self.variables {
            let name = variable["name"].as_str().ok_or_else(unsupported)?;
            let default = variable.get("default");
            if !self.names.iter().any(|key| key == name) {
                if let Some(default) = default {
                    if variable["type"] == "File" && !default["value"].is_null() {
                        return Err(unsupported());
                    }
                    data.insert(name.into(), default.clone());
                }
                continue;
            }
            let supplied = patch.get(name);
            let Some(raw) = supplied.or_else(|| run.input.get(name)).or(default) else {
                continue;
            };
            let checked = normalized(variable, raw, supplied.is_none());
            let checked = match checked {
                Ok(value) => resource(tx, run.id, variable, &value)
                    .await
                    .map(|metadata| (value, metadata)),
                Err(err) => Err(err),
            };
            let (value, metadata) = match checked {
                Ok(pair) => pair,
                Err(err)
                    if supplied.is_none() && err.status() == StatusCode::UNPROCESSABLE_ENTITY =>
                {
                    issues.insert(name.into(), json!("Input must be supplied again"));
                    continue;
                }
                Err(err) => return Err(err),
            };
            if supplied.is_some() || run.input.get(name) != Some(&value) {
                let mut origin = if supplied.is_some() {
                    json!({"kind":"human","actor_user_id":actor.user.id})
                } else {
                    json!({"kind":"default","definition_revision":run.launch_snapshot["definition"]["revision"]})
                };
                let canonical = crate::app::document::canonical_data(&value.to_string())
                    .map_err(|_| unsupported())?;
                origin["value_sha256"] = json!(hex::encode(Sha256::digest(canonical)));
                if let Some(metadata) = metadata {
                    origin["resource"] = metadata
                }
                let mut prior = run.input_provenance[name].clone();
                if let Some(obj) = prior.as_object_mut() {
                    obj.remove("recorded_at");
                }
                if origin != prior {
                    origin["recorded_at"] = json!(now);
                    origins.insert(name.into(), origin);
                }
            }
            selected.insert(name.into(), value.clone());
            data.insert(name.into(), value);
        }
        let missing: Vec<_> = self
            .names
            .iter()
            .filter(|name| !selected.contains_key(*name))
            .collect();
        let ready = missing.is_empty() && issues.is_empty();
        let release = receipt.is_some() && ready;
        if receipt.is_some() && !ready && !self.changed {
            return Err(bad("Complete every selected input before starting"));
        }
        if release {
            let plan = self.plan.as_ref().ok_or_else(unsupported)?;
            native_launch::check_plan(tx, actor, run.launcher_agent_id, plan).await?;
            data = plan.input(&selected).map_err(bad)?;
            run.launch_snapshot["http_dispatch_runtime"] = json!("rust");
            run.launch_snapshot["http_role_id"] = json!(actor.role_id);
            run.launch_snapshot["native_work_requester"] = json!(actor.user.id);
            run.launch_snapshot["participant_agents"] = json!([run.launcher_agent_id]);
            preparation["human_start"] = json!(receipt);
            run.status = "queued".into();
        }
        let data = Value::Object(data);
        let encoded = data.to_string();
        if encoded.len() > 2_000_000 {
            return Err(bad("Invalid Process input size or text"));
        }
        if run.data != data || self.changed || !patch.is_empty() && issues != previous {
            run.data_revision = run.data_revision.checked_add(1).ok_or_else(unsupported)?;
        }
        if !patch.is_empty() {
            preparation["human_revision"] = json!(run.data_revision)
        }
        preparation["status"] = json!(if release {
            "completed"
        } else if ready {
            "ready"
        } else {
            "collecting"
        });
        preparation["issues"] = Value::Object(issues);
        preparation["names"] = json!(self.names);
        preparation["missing"] = json!(missing);
        preparation["question"] = json!("");
        if release {
            run.engine_metadata["native"] =
                json!({"status":"queued","execution_profile":PROFILE,"initialized":false})
        }
        run.launch_snapshot["input"] = data.clone();
        run.data = data;
        sqlx::query("UPDATE public.process_runs SET status=$2, data_revision=$3, launch_snapshot=$4, engine_metadata=$5,
            data=$6, input=$6, input_provenance=input_provenance||$7,updated_at=clock_timestamp(),
            requester_user_id=CASE WHEN $2='queued' THEN $8 ELSE requester_user_id END WHERE id=$1")
            .bind(run.id).bind(&run.status).bind(run.data_revision).bind(&run.launch_snapshot).bind(&run.engine_metadata)
            .bind(&run.data).bind(json!(origins)).bind(actor.user.id).execute(&mut **tx).await?;
        if !origins.is_empty() {
            event(
                tx,
                run.id,
                &Uuid::new_v4().to_string(),
                "native",
                "run.inputs.provenance",
                json!({"changes":origins}),
            )
            .await?;
        }
        event(
            tx,
            run.id,
            &Uuid::new_v4().to_string(),
            "native",
            "run.inputs.waiting",
            json!({"missing":missing}),
        )
        .await?;
        if release {
            sqlx::query("INSERT INTO public.process_start_jobs(run_id) VALUES($1)")
                .bind(run.id)
                .execute(&mut **tx)
                .await?;
            event(
                tx,
                run.id,
                "inputs:completed",
                "native",
                "run.inputs.completed",
                json!({}),
            )
            .await?;
            event(
                tx,
                run.id,
                "engine:start:requested",
                "galaris",
                "engine.start.requested",
                json!({"service_code":"galaris"}),
            )
            .await?;
        }
        realtime::updated(
            tx,
            run.id,
            if release {
                Status::Queued
            } else {
                Status::Waiting
            },
        )
        .await?;
        Ok(run.response())
    }
}
