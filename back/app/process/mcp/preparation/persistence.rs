use super::*;

impl Inputs {
    pub(super) async fn save(
        &self,
        tx: &mut Tx<'_>,
        dossier: &Value,
    ) -> Result<(), InferenceError> {
        let count=sqlx::query("UPDATE public.conversation_rounds SET process_preparations=coalesce(process_preparations,'{}'::jsonb)||jsonb_build_object($2::text,$3::jsonb)
   WHERE id=$1 AND room_id=$4 AND requester_user_id=$5 AND coalesce(process_preparations->$2::text,'null'::jsonb)=$6
   AND octet_length((coalesce(process_preparations,'{}'::jsonb)||jsonb_build_object($2::text,$3::jsonb))::text)<=2000000")
   .bind(self.origin).bind(&self.row.workflow).bind(dossier).bind(self.room).bind(self.user).bind(&self.prior)
   .execute(&mut **tx).await.map_err(storage)?.rows_affected();
        if count != 1 {
            return Err(DENIED);
        }
        Ok(())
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
    "input_preparation":{"status":dossier["status"],"missing":dossier["missing"],"names":names,"issues":{},"question":dossier["question"]}});
        let snapshot = json!({"version":1,"workflow_id":self.row.workflow,"process_label":self.row.label,"service_code":"galaris",
      "input":self.known,"files":[],"participant_agents":[self.agent],"start_event_id":self.plan.start,
      "definition":{"xml":self.row.xml,"graph":self.graph,"revision":self.row.revision},"mcp_dispatch_runtime":"rust",
      "native_dossier":self.origin,"native_participant":self.user});
        let mut changes = Map::new();
        for (name, value) in &self.known {
            if self.prior["values"].get(name) == Some(value) {
                continue;
            }
            let origin = if self.plan.uses_default(name, value) {
                "default"
            } else {
                "conversation"
            };
            changes.insert(
                name.clone(),
                json!({"kind":origin,"reference":format!("galaris://text/{}",self.round),
        "value_sha256":hash(value.clone()),"recorded_at":chrono::Utc::now()}),
            );
        }
        let (run, revision) = if created {
            let run = Uuid::new_v4();
            sqlx::query("INSERT INTO public.process_runs(id,process_id,launcher_agent_id,requester_user_id,engine_code,correlation_id,callback_token,launch_snapshot,input,data,idempotency_key,engine_metadata,input_provenance,status)
      VALUES($1,$2,$3,$4,'galaris',$5,$6,$7,$8,$8,$9,$10,$11,'waiting')")
      .bind(run).bind(self.definition).bind(self.agent).bind(self.user).bind(format!("proc-{}",run.simple()))
      .bind(format!("{}{}",Uuid::new_v4().simple(),Uuid::new_v4().simple())).bind(&snapshot).bind(json!(self.known))
      .bind(format!("conversation-preparation:{}:{}:1",self.origin,self.definition)).bind(metadata).bind(json!(changes))
      .execute(&mut **tx).await.map_err(storage)?;
            sqlx::query("INSERT INTO public.conversation_process_links(id,round_id,process_run_id,action_key) VALUES($1,$2,$3,$4)")
      .bind(Uuid::new_v4()).bind(self.origin).bind(run).bind(format!("input-preparation:{}",self.definition)).execute(&mut **tx).await.map_err(storage)?;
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
            let run = self.id()?;
            let revision=sqlx::query_scalar::<_,i32>("UPDATE public.process_runs SET status=$2,engine_metadata=$3,
       input=$4,data=$4,launch_snapshot=$5,input_provenance=input_provenance||$6,data_revision=data_revision+(data<>$4)::integer,
       updated_at=clock_timestamp(),finished_at=CASE WHEN $2='cancelled' THEN clock_timestamp() ELSE NULL END
       WHERE id=$1 AND launcher_agent_id=$7 AND requester_user_id=$8 AND process_id=$9 AND status='waiting' AND deleted_at IS NULL
       AND data_revision=$10 AND launch_snapshot->'native_dossier'=to_jsonb($11::uuid) AND launch_snapshot->'definition'=$5->'definition'
       AND input=$12 AND engine_metadata#>>'{input_preparation,status}' IN ('collecting','ready') RETURNING data_revision")
       .bind(run).bind(state).bind(metadata).bind(json!(self.known)).bind(snapshot).bind(json!(changes)).bind(self.agent).bind(self.user)
       .bind(self.definition).bind(self.revision()?).bind(self.origin).bind(&self.prior["values"])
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
            || (!self.proposed.is_empty() && self.proposed != self.known)
        {
            return Err(DENIED);
        }
        let data = self.plan.input(&self.known).map_err(|_| INVALID)?;
        let run = self.id()?;
        let changed=sqlx::query("UPDATE public.process_runs SET status='queued',updated_at=clock_timestamp(),input=$2,data=$2,
      launch_snapshot=jsonb_set(launch_snapshot,'{input}',$2),engine_metadata=jsonb_set(jsonb_set(engine_metadata,'{input_preparation,status}',to_jsonb('completed'::text)),'{native,status}',to_jsonb('queued'::text))
      WHERE id=$1 AND status='waiting' AND deleted_at IS NULL AND process_id=$3 AND launcher_agent_id=$4 AND requester_user_id=$5
      AND input=$6 AND launch_snapshot->'native_dossier'=to_jsonb($7::uuid) AND data_revision=$8 AND engine_metadata#>>'{input_preparation,status}'='ready'
      AND launch_snapshot#>'{definition,graph}'=$9
      AND NOT EXISTS(SELECT FROM public.conversation_process_links WHERE round_id=$10 AND process_run_id<>$1)
      AND EXISTS(SELECT FROM public.conversation_process_links WHERE round_id=$7 AND process_run_id=$1)")
   .bind(run).bind(json!(data)).bind(self.definition).bind(self.agent).bind(self.user).bind(json!(self.known)).bind(self.origin).bind(self.revision()?)
   .bind(&self.graph).bind(self.round).execute(&mut **tx).await.map_err(storage)?.rows_affected();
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
