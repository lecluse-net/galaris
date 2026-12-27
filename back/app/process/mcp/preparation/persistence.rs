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
) -> Result<Definition, InferenceError> {
    let run: Uuid = serde_json::from_value(prior["run_id"].clone()).map_err(|_| DENIED)?;
    let revision: i32 =
        serde_json::from_value(prior["definition_revision"].clone()).map_err(|_| DENIED)?;
    sqlx::query_as(
        "SELECT engine_code AS engine, launch_snapshot->>'workflow_id' AS workflow,
                launch_snapshot->>'process_label' AS label,
                launch_snapshot#>>'{definition,xml}' AS xml, $7::integer AS revision
           FROM public.process_runs
          WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id=$3 AND process_id=$4
            AND engine_code='galaris' AND deleted_at IS NULL
            AND launch_snapshot->'native_dossier'=to_jsonb($5::uuid)
            AND launch_snapshot->>'workflow_id'=$6
            AND launch_snapshot#>'{definition,revision}'=to_jsonb($7::integer)",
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
) -> Result<Option<Observed>, InferenceError> {
    if prior["run_id"].is_null()
        || !matches!(prior["status"].as_str(), Some("ready" | "collecting"))
    {
        return Ok(None);
    }
    let run = serde_json::from_value::<Uuid>(prior["run_id"].clone()).map_err(|_| DENIED)?;
    let row = sqlx::query_as::<_, Observed>(
        "SELECT id AS run, data_revision AS revision, input,
                engine_metadata->'input_preparation' AS preparation,
                coalesce(launch_snapshot->'input_sources','{}'::jsonb) AS sources,
                launch_snapshot#>'{definition,revision}' AS definition_revision
           FROM public.process_runs
          WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id=$3 AND process_id=$4
            AND status='waiting' AND deleted_at IS NULL
            AND launch_snapshot->'native_dossier'=to_jsonb($5::uuid)
            AND engine_metadata#>>'{input_preparation,status}' IN ('collecting','ready')
          FOR SHARE",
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
    ) -> Result<(), InferenceError> {
        if !crate::app::conversation::save_preparation(
            tx,
            self.origin,
            self.room,
            self.user,
            &self.row.workflow,
            &self.prior,
            dossier,
        )
        .await
        .map_err(storage)?
        {
            return Err(DENIED);
        }
        Ok(())
    }

    // A human may supply several answers before authorizing a launch. Until
    // there is a run, keep their original receipts with the draft itself.
    pub(super) fn origins(&self) -> Result<Map<String, Value>, InferenceError> {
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
                crate::app::document::canonical_data(&value.to_string()).map_err(|_| INVALID)?;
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
    ) -> Result<(), InferenceError> {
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
        let changes = self.origins()?;
        let (run, revision) = if created {
            let run = Uuid::new_v4();
            sqlx::query("INSERT INTO public.process_runs(id,process_id,launcher_agent_id,requester_user_id,engine_code,correlation_id,callback_token,launch_snapshot,input,data,idempotency_key,engine_metadata,input_provenance,status)
      VALUES($1,$2,$3,$4,'galaris',$5,$6,$7,$8,$8,$9,$10,$11,'waiting')")
      .bind(run).bind(self.definition).bind(self.agent).bind(self.user).bind(format!("proc-{}",run.simple()))
      .bind(format!("{}{}",Uuid::new_v4().simple(),Uuid::new_v4().simple())).bind(&snapshot).bind(json!(self.known))
      .bind(format!("conversation-preparation:{}:{}:1",self.origin,self.definition)).bind(metadata).bind(json!(changes))
      .execute(&mut **tx).await.map_err(storage)?;
            crate::app::conversation::link_process(
                tx,
                self.origin,
                run,
                &format!("input-preparation:{}", self.definition),
            )
            .await
            .map_err(storage)?;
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
            let revision=sqlx::query_scalar::<_,i32>("UPDATE public.process_runs SET status=$2,engine_metadata=$3,
       input=$4,data=$4,launch_snapshot=$5,input_provenance=(input_provenance-ARRAY(SELECT key FROM jsonb_object_keys(input_provenance) AS keys(key)
           WHERE NOT ($4::jsonb ? key)))||$6,
       data_revision=data_revision+(data<>$4 OR engine_metadata#>'{input_preparation,issues}' IS DISTINCT FROM $3::jsonb#>'{input_preparation,issues}')::integer,
       updated_at=clock_timestamp(),finished_at=CASE WHEN $2='cancelled' THEN clock_timestamp() ELSE NULL END
       WHERE id=$1 AND launcher_agent_id=$7 AND requester_user_id=$8 AND process_id=$9 AND status='waiting' AND deleted_at IS NULL
       AND data_revision=$10 AND launch_snapshot->'native_dossier'=to_jsonb($11::uuid)
       AND launch_snapshot#>'{definition,revision}'=$13
       AND input=$12 AND engine_metadata#>>'{input_preparation,status}' IN ('collecting','ready') RETURNING data_revision")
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

    fn revision(&self) -> Result<i32, InferenceError> {
        serde_json::from_value(self.prior["synced_run_revision"].clone()).map_err(|_| DENIED)
    }
    fn id(&self) -> Result<Uuid, InferenceError> {
        serde_json::from_value(self.prior["run_id"].clone()).map_err(|_| DENIED)
    }

    pub(crate) async fn start(&self, tx: &mut Tx<'_>) -> Result<Value, InferenceError> {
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
                InferenceError::Storage
            } else {
                DENIED
            }
        })?;
        let data = self.plan.input(&self.known).map_err(|_| INVALID)?;
        let run = self.id()?;
        let changed=sqlx::query("UPDATE public.process_runs SET status='queued',updated_at=clock_timestamp(),input=$2,data=$2,
      launch_snapshot=jsonb_set(jsonb_set(launch_snapshot,'{input}',$2),'{participant_agents}',$11),engine_metadata=jsonb_set(jsonb_set(engine_metadata,'{input_preparation,status}',to_jsonb('completed'::text)),'{native,status}',to_jsonb('queued'::text))
      WHERE id=$1 AND status='waiting' AND deleted_at IS NULL AND process_id=$3 AND launcher_agent_id=$4 AND requester_user_id=$5
      AND input=$6 AND launch_snapshot->'native_dossier'=to_jsonb($7::uuid) AND data_revision=$8 AND engine_metadata#>>'{input_preparation,status}'='ready'
      AND launch_snapshot#>'{definition,graph}'=$9
      AND NOT EXISTS(SELECT FROM public.conversation_process_links WHERE round_id=$10 AND process_run_id<>$1)
      AND EXISTS(SELECT FROM public.conversation_process_links WHERE round_id=$7 AND process_run_id=$1)")
   .bind(run).bind(json!(data)).bind(self.definition).bind(self.agent).bind(self.user).bind(json!(self.known)).bind(self.origin).bind(self.revision()?)
   .bind(&self.graph).bind(self.round).bind(json!(self.plan.participants(self.agent))).execute(&mut **tx).await.map_err(storage)?.rows_affected();
        if changed != 1 {
            return Err(DENIED);
        }
        sqlx::query("INSERT INTO public.process_start_jobs(run_id) VALUES($1)")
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
