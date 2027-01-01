use crate::app::process::persistence::mcp as statements;
use super::*;

/// Reload a superseded definition from the participant's own reservation.
/// A receipt replay must not take a lock on a running process.
pub(super) async fn reserved_definition(
    tx: &mut Tx<'_>,
    prior: &Value,
    origin: Uuid,
    agent: i32,
    user: i32,
    definition: i32,
    workflow: &str,
) -> Result<Definition, CapabilityError> {
    let run: Uuid = serde_json::from_value(prior["run_id"].clone()).map_err(|_| DENIED)?;
    let revision: i32 =
        serde_json::from_value(prior["definition_revision"].clone()).map_err(|_| DENIED)?;
    sqlx::query_as(
        statements::RESERVED_DEFINITION_SELECT_RUNS,
    )
    .bind(run)
    .bind(agent)
    .bind(user)
    .bind(definition)
    .bind(origin)
    .bind(workflow)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)
}

#[derive(sqlx::FromRow)]
pub(super) struct Observed {
    pub(super) run: Uuid,
    pub(super) revision: i32,
    pub(super) input: Value,
    pub(super) preparation: Value,
    pub(super) sources: Value,
    pub(super) definition_revision: Value,
}

pub(super) async fn observe(
    tx: &mut Tx<'_>,
    prior: &Value,
    origin: Uuid,
    agent: i32,
    user: i32,
    definition: i32,
) -> Result<Option<Observed>, CapabilityError> {
    if prior["run_id"].is_null()
        || !matches!(prior["status"].as_str(), Some("ready" | "collecting"))
    {
        return Ok(None);
    }
    let run = serde_json::from_value::<Uuid>(prior["run_id"].clone()).map_err(|_| DENIED)?;
    let row = sqlx::query_as::<_, Observed>(
        statements::OBSERVE_SELECT_RUNS,
    )
    .bind(run)
    .bind(agent)
    .bind(user)
    .bind(definition)
    .bind(origin)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
    Ok(Some(row))
}

impl Inputs {
    pub(super) async fn save(
        &self,
        tx: &mut Tx<'_>,
        dossier: &Value,
    ) -> Result<(), CapabilityError> {
        let save = Save {
            origin: self.origin, room: self.room, user: self.user,
            workflow: &self.row.workflow, prior: &self.prior, dossier,
        };
        if !SAVE.emit((&mut **tx, save)).await.map_err(unavailable)
            .and_then(|result| result).map_err(storage)?
        {
            return Err(DENIED);
        }
        Ok(())
    }

    // A human may supply several answers before authorizing a launch. Until
    // there is a run, keep their original receipts with the draft itself.
    pub(super) async fn origins(&self) -> Result<Map<String, Value>, CapabilityError> {
        let mut changes = Map::new();
        let recorded = chrono::Utc::now();
        for (name, value) in &self.known {
            if self
                .observed
                .as_ref()
                .is_some_and(|o| o.input.get(name) == Some(value))
            {
                continue;
            }
            if self.observed.is_none()
                && self.prior["values"].get(name) == Some(value)
                && let Some(origin) = self.prior["input_provenance"].get(name)
            {
                changes.insert(name.clone(), origin.clone());
                continue;
            }
            let canonical =
                crate::app::process::capabilities::canonical_data(&value.to_string()).await.map_err(|_| INVALID)?;
            let mut receipt = json!({
                "kind":"conversation", "recorded_at":recorded,
                "value_sha256":hex::encode(Sha256::digest(canonical))
            });
            if self.plan.uses_default(name, value) {
                receipt["kind"] = json!("default");
                receipt["definition_revision"] = json!(self.row.revision);
            } else if self.observed.is_some() || self.prior["values"].get(name) != Some(value) {
                receipt["reference"] = json!(format!("galaris://text/{}", self.round));
            }
            changes.insert(name.clone(), receipt);
        }
        Ok(changes)
    }

    pub(super) async fn sync(
        &self,
        tx: &mut Tx<'_>,
        dossier: &mut Value,
        created: bool,
    ) -> Result<(), CapabilityError> {
        let cancel = dossier["status"] == "cancelled";
        let state = if cancel { "cancelled" } else { "waiting" };
        let names = self.plan.selected_inputs().collect::<Vec<_>>();
        let metadata = json!({"native":{"status":state,"initialized":false,"execution_profile":admission::PROFILE},
    "input_preparation":{"status":dossier["status"],"missing":dossier["missing"],"names":names,"issues":self.issues,"question":dossier["question"]}});
        let mut snapshot = json!({"version":1,"workflow_id":self.row.workflow,"process_label":self.row.label,"service_code":"galaris",
      "input":self.known,"files":[],"participant_agents":[self.agent],"start_event_id":self.plan.start,
      "definition":{"xml":self.row.xml,"graph":self.graph,"revision":self.row.revision},"mcp_dispatch_runtime":"rust",
      "native_dossier":self.origin,"native_participant":self.user,"native_work_requester":self.user,
      "native_room":self.room,"input_sources":self.sources});
        if !self.assignments.is_empty() {
            snapshot["actor_assignments"] = json!(self.assignments);
        }
        let changes = self.origins().await?;
        let (run, revision) = if created {
            let run = Uuid::new_v4();
            sqlx::query(statements::SYNC_INSERT_RUNS)
      .bind(run).bind(self.definition).bind(self.agent).bind(self.user).bind(format!("proc-{}",run.simple()))
      .bind(format!("{}{}",Uuid::new_v4().simple(),Uuid::new_v4().simple())).bind(&snapshot).bind(json!(self.known))
      .bind(format!("conversation-preparation:{}:{}:1",self.origin,self.definition)).bind(metadata).bind(json!(changes))
      .execute(&mut **tx).await.map_err(storage)?;
            LINK.emit((&mut **tx, self.origin, run, self.definition)).await
                .map_err(unavailable).and_then(|result| result).map_err(storage)?;
            admission::event(
                tx,
                run,
                "run:created",
                "galaris",
                "run.created",
                json!({"workflow_id":self.row.workflow}),
            )
            .await
            .map_err(storage)?;
            realtime::waiting(tx, run).await.map_err(storage)?;
            (run, 1)
        } else {
            let observed = self.observed.as_ref().ok_or(DENIED)?;
            let run = observed.run;
            let revision=sqlx::query_scalar::<_,i32>(statements::SYNC_UPDATE_RUNS)
       .bind(run).bind(state).bind(metadata).bind(json!(self.known)).bind(snapshot).bind(json!(changes)).bind(self.agent).bind(self.user)
       .bind(self.definition).bind(observed.revision).bind(self.origin).bind(&observed.input).bind(&observed.definition_revision)
       .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
            realtime::updated(
                tx,
                run,
                if cancel {
                    realtime::Status::Cancelled
                } else {
                    realtime::Status::Waiting
                },
            )
            .await
            .map_err(storage)?;
            (run, revision)
        };
        let event = if cancel {
            "run.inputs.cancelled"
        } else {
            "run.inputs.waiting"
        };
        admission::event(
            tx,
            run,
            &format!("inputs:{}", dossier["revision"]),
            "native",
            event,
            json!({"missing":dossier["missing"]}),
        )
        .await
        .map_err(storage)?;
        if !changes.is_empty() {
            admission::event(
                tx,
                run,
                &format!("origins:{}", dossier["revision"]),
                "native",
                "run.inputs.provenance",
                json!({"changes":changes}),
            )
            .await
            .map_err(storage)?;
        }
        dossier["run_id"] = json!(run);
        dossier["run_status"] = json!(state);
        dossier["synced_run_revision"] = json!(revision);
        Ok(())
    }

    fn revision(&self) -> Result<i32, CapabilityError> {
        serde_json::from_value(self.prior["synced_run_revision"].clone()).map_err(|_| DENIED)
    }
    fn id(&self) -> Result<Uuid, CapabilityError> {
        serde_json::from_value(self.prior["run_id"].clone()).map_err(|_| DENIED)
    }

    pub async fn start(&self, tx: &mut Tx<'_>) -> Result<Value, CapabilityError> {
        if self.prior["status"] != "ready"
            || self.prior["input_binding"] != self.fingerprint
            || self.prior["single_launch"] != true
            || self.prior["launch_requested"] != true
            || self.prior["values"] != json!(self.known)
            || self.prior["definition_revision"] != self.row.revision
            || !self.issues.is_empty()
            || self.prior["sources"] != json!(self.sources)
            || (!self.proposed.is_empty() && self.proposed != self.known)
        {
            return Err(DENIED);
        }
        crate::app::process::native_launch::check_requester(
            tx, self.user, None, self.agent, &self.plan,
        )
        .await
        .map_err(|error| {
            if error.status().is_server_error() {
                CapabilityError::Storage
            } else {
                DENIED
            }
        })?;
        let data = self.plan.input(&self.known).map_err(|_| INVALID)?;
        let run = self.id()?;
        if !crate::app::process::capabilities::DOSSIER_LINK.emit((&mut **tx, run, self.origin, self.round))
            .await.map_err(|_| CapabilityError::Storage)?.map_err(storage)? {
            return Err(DENIED);
        }
        let changed=sqlx::query(statements::START_UPDATE_RUNS)
   .bind(run).bind(json!(data)).bind(self.definition).bind(self.agent).bind(self.user).bind(json!(self.known)).bind(self.origin).bind(self.revision()?)
   .bind(&self.graph).bind(json!(self.plan.participants(self.agent))).execute(&mut **tx).await.map_err(storage)?.rows_affected();
        if changed != 1 {
            return Err(DENIED);
        }
        sqlx::query(statements::START_INSERT_START_JOBS)
            .bind(run)
            .execute(&mut **tx)
            .await
            .map_err(storage)?;
        admission::event(
            tx,
            run,
            "engine:start:requested",
            "galaris",
            "engine.start.requested",
            json!({"service_code":"galaris"}),
        )
        .await
        .map_err(storage)?;
        let mut updated = self.prior.clone();
        updated["status"] = json!("launched");
        updated["run_status"] = json!("queued");
        self.save(tx, &updated).await?;
        realtime::updated(tx, run, realtime::Status::Queued)
            .await
            .map_err(storage)?;
        Ok(
            json!({"run_id":run,"created":false,"started":true,"status":"queued","deduplicated":false}),
        )
    }
}
