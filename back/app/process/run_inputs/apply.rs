use super::*;
use crate::app::process::mcp::preparation::collection;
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
    let typed = stored || raw.get("type").is_some() && raw.get("value").is_some();
    collection::normalize(variable, raw, typed)
        .ok_or_else(|| bad("Process input has an invalid typed value"))
}

async fn validate_files(
    tx: &mut Tx<'_>,
    actor: &Actor,
    run: Uuid,
    agent: i32,
    snapshot: &mut Value,
    variables: &[Value],
    selected: &mut Map<String, Value>,
    issues: &mut Map<String, Value>,
    patch: &Map<String, Value>,
) -> Result<BTreeMap<String, Value>, ApiError> {
    let dossier = native_launch::with_dossier(snapshot);
    let mut live = if dossier {
        let room =
            serde_json::from_value(snapshot["native_room"].clone()).map_err(|_| unavailable())?;
        collection::sources(
            tx,
            room,
            agent,
            actor.user.id,
            Some(run),
            variables,
            selected,
        )
        .await
        .map_err(|e| match e {
            crate::app::process::capabilities::CapabilityError::Storage => ApiError::internal(),
            _ => unavailable(),
        })?
    } else {
        resource_sources(
            tx,
            run,
            agent,
            actor.user.id,
            actor.role_id,
            &collection::references(variables, selected),
        )
        .await?
    };
    collection::validate_sources(
        variables,
        selected,
        &live,
        snapshot.get("input_sources"),
        issues,
    );
    if patch.keys().any(|name| issues.contains_key(name)) {
        return Err(bad(
            "A current file matching the input declaration is required",
        ));
    }
    let valid = collection::references(variables, selected);
    live.retain(|uri, _| valid.contains(uri));
    if dossier {
        snapshot["input_sources"] = json!(live);
    }
    Ok(live)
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
                    if matches!(variable["type"].as_str(), Some("File" | "Document"))
                        && !default["value"].is_null()
                    {
                        let refs = collection::references(
                            std::slice::from_ref(variable),
                            &Map::from_iter([(name.into(), default.clone())]),
                        );
                        let live = resource_sources(
                            tx,
                            run.id,
                            run.launcher_agent_id,
                            actor.user.id,
                            actor.role_id,
                            &refs,
                        )
                        .await?;
                        let mut checked = Map::from_iter([(
                            name.to_owned(),
                            normalized(variable, default, true)?,
                        )]);
                        collection::validate_sources(
                            std::slice::from_ref(variable),
                            &mut checked,
                            &live,
                            None,
                            &mut issues,
                        );
                    }
                    data.insert(name.into(), default.clone());
                }
                continue;
            }
            let supplied = patch.get(name);
            let Some(raw) = supplied.or_else(|| run.input.get(name)).or(default) else {
                continue;
            };
            match normalized(variable, raw, supplied.is_none()) {
                Ok(value) => {
                    selected.insert(name.into(), value);
                }
                Err(_) if supplied.is_none() => {
                    issues.insert(name.into(), json!("Input must be supplied again"));
                }
                Err(err) => return Err(err),
            }
        }
        let files = validate_files(
            tx,
            actor,
            run.id,
            run.launcher_agent_id,
            &mut run.launch_snapshot,
            &self.variables,
            &mut selected,
            &mut issues,
            &patch,
        )
        .await?;
        for (name, value) in &selected {
            let supplied = patch.get(name);
            if supplied.is_some() || run.input.get(name) != Some(value) {
                let mut origin = if supplied.is_some() {
                    json!({"kind":"human","actor_user_id":actor.user.id})
                } else {
                    json!({"kind":"default","definition_revision":run.launch_snapshot["definition"]["revision"]})
                };
                let canonical = crate::app::process::capabilities::canonical_data(&value.to_string()).await
                    .map_err(|_| unsupported())?;
                origin["value_sha256"] = json!(hex::encode(Sha256::digest(canonical)));
                if matches!(value["type"].as_str(), Some("File" | "Document"))
                    && let Some(uri) = value["value"].as_str()
                    && let Some(info) = files.get(uri)
                {
                    origin["resource"] = json!({"reference":uri,"checksum":info["checksum"]});
                }
                let mut prior = run.input_provenance[name].clone();
                if let Some(obj) = prior.as_object_mut() {
                    obj.remove("recorded_at");
                }
                if origin != prior {
                    origin["recorded_at"] = json!(now);
                    origins.insert(name.clone(), origin);
                }
            }
            data.insert(name.clone(), value.clone());
        }
        let missing: Vec<_> = self
            .names
            .iter()
            .filter(|name| !selected.contains_key(*name) || issues.contains_key(*name))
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
            run.launch_snapshot["participant_agents"] =
                json!(plan.participants(run.launcher_agent_id));
            preparation["human_start"] = json!(receipt);
            run.status = "queued".into();
        }
        let data = Value::Object(data);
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
            let native = &mut run.engine_metadata["native"];
            native["status"] = json!("queued");
            native["execution_profile"] = json!(PROFILE);
            native["initialized"] = json!(false);
        }
        run.launch_snapshot["input"] = data.clone();
        run.data = data;
        sqlx::query("UPDATE public.process_runs SET status=$2, data_revision=$3, launch_snapshot=$4, engine_metadata=$5,
            data=$6, input=$6, input_provenance=(input_provenance-ARRAY(SELECT key FROM jsonb_object_keys(input_provenance) AS keys(key)
                WHERE NOT ($6::jsonb ? key)))||$7,updated_at=clock_timestamp(),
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
