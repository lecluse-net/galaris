//! Submit typed results only from the active Work linked to the frozen task.
//! The scheduler consumes the receipt when the Work completes.
pub(crate) mod question;
use super::*;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(crate) struct Activity {
    node: Uuid,
    run: Uuid,
    agent: i32,
    signature: [u8; 32],
    previous: Value,
    outputs: Map<String, Value>,
}
impl Activity {
    pub(crate) fn signature(&self) -> [u8; 32] {
        self.signature
    }
    pub(crate) async fn admit(
        tx: &mut Tx<'_>,
        work: Uuid,
        agent: i32,
    ) -> Result<Self, InferenceError> {
        // Only the Process FK, current agent and matching Work metadata together
        // can establish assignment. Never trust a user-supplied run identifier.
        let rows:Vec<(Uuid,Uuid,Uuid,Value,Value,String,i32)>=sqlx::query_as(
 "SELECT r.id,n.id,a.id,r.launch_snapshot#>'{definition,graph}',coalesce(n.context->'activity_result','null'::jsonb),n.node_key,r.launcher_agent_id
 FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
 JOIN public.process_runs r ON r.id=n.run_id JOIN public.work w ON w.id=a.work_id
 WHERE a.work_id=$1 AND w.agent_id=$2 AND w.status='EXEC' AND w.execution_result IS NULL AND w.ai
 AND NOT w.paused AND NOT w.cancel_requested AND w.requester_agent_id=r.launcher_agent_id
 AND w.data->>'process_run_id'=r.id::text AND w.data->>'process_node_run_id'=n.id::text
 AND w.parent_id IS NULL AND w.source_work_id IS NOT DISTINCT FROM r.work_id
 AND a.status='accepted' AND n.status='waiting' AND r.deleted_at IS NULL
 AND r.status IN ('running','waiting','queued') AND r.engine_code='galaris'
 AND coalesce(r.engine_metadata#>>'{native,cancel_requested}','false')='false'
 AND (n.context->>'activity_question' IS NULL OR (w.data->'native_process_activity'='true' AND n.context#>>'{activity_question,status}' IN ('pending','answered') AND n.context#>'{activity_question,id}'=w.data#>'{input_request,key}'))
 AND r.launch_snapshot#>>'{definition,graph,schema_version}'='galaris.bpmn/v2'
 LIMIT 2 FOR SHARE OF w,r,n,a").bind(work).bind(agent).fetch_all(&mut **tx).await.map_err(storage)?;
        let [(run, node, attempt, graph, previous, key, launcher)] = rows.as_slice() else {
            return Err(DENIED);
        };
        let task = crate::app::process::execution_plan::iteration::activity(graph,key)
            .filter(|n| n["kind"] == "task")
            .ok_or(DENIED)?;
        let role = task["config"]["actor"].as_str();
        let fallback = graph["execution_agent_id"]
            .as_i64()
            .and_then(|id| i32::try_from(id).ok());
        let executor = match role {
            Some("_launching_agent") => *launcher,
            Some(id) => {
                let actor = graph["actors"]
                    .as_array()
                    .and_then(|actors| {
                        actors
                            .iter()
                            .find(|v| v["id"] == id && v["kind"] == "agent")
                    })
                    .ok_or(DENIED)?;
                actor["agent_id"]
                    .as_i64()
                    .and_then(|id| i32::try_from(id).ok())
                    .or(fallback)
                    .unwrap_or(*launcher)
            }
            None => fallback.unwrap_or(*launcher),
        };
        if agent != executor {
            return Err(DENIED);
        }
        let mut outputs = Map::new();
        // The BPMN compiler omits empty selections and variable registries.
        // An explicitly malformed list must still fail admission.
        fn list(value: Option<&Value>) -> Result<&[Value], InferenceError> {
            match value {
                None => Ok(&[][..]),
                Some(Value::Array(items)) => Ok(items.as_slice()),
                _ => Err(DENIED),
            }
        }
        let registry = list(graph.get("variables"))?;
        for name in list(task.get("outputs"))? {
            let declaration = registry.iter().find(|v| v["name"] == *name).ok_or(DENIED)?;
            if !matches!(
                declaration["type"].as_str(),
                Some(
                    "string"
                        | "int"
                        | "bool"
                        | "float"
                        | "date"
                        | "datetime"
                        | "array"
                        | "object"
                        | "File"
                        | "Document"
                )
            ) {
                return Err(DENIED);
            }
            outputs.insert(name.as_str().ok_or(DENIED)?.to_owned(), declaration.clone());
        }
        let signature = Sha256::digest(
            serde_json::to_vec(&(work, agent, run, node, attempt, graph, key, launcher))
                .map_err(|_| DENIED)?,
        )
        .into();
        Ok(Self {
            node: *node,
            run: *run,
            agent,
            signature,
            previous: previous.clone(),
            outputs,
        })
    }
    fn receipt(&self, args: &Map<String, Value>) -> Result<Value, InferenceError> {
        if args
            .keys()
            .any(|k| !matches!(k.as_str(), "message" | "output"))
        {
            return Err(INVALID);
        }
        let message = match args.get("message") {
            None => "",
            Some(v) => v.as_str().ok_or(INVALID)?,
        };
        if message.contains('\0') {
            return Err(INVALID);
        }
        let mut output = Map::new();
        for (key, value) in args
            .get("output")
            .and_then(Value::as_object)
            .ok_or(INVALID)?
        {
            let declaration = self.outputs.get(key).ok_or(INVALID)?;
            output.insert(
                key.clone(),
                super::preparation::collection::normalize(declaration, value, false)
                    .ok_or(INVALID)?,
            );
        }
        Ok(json!({"output":output,"message":message}))
    }
    pub(crate) fn verify(
        &self,
        args: &Map<String, Value>,
        result: &Value,
    ) -> Result<(), InferenceError> {
        if self.receipt(args)? == self.previous && *result == json!({"accepted":true}) {
            Ok(())
        } else {
            Err(DENIED)
        }
    }
    pub(crate) async fn complete(
        &self,
        tx: &mut Tx<'_>,
        args: &Map<String, Value>,
    ) -> Result<Value, InferenceError> {
        let receipt = self.receipt(args)?;
        if self.previous.is_null() {
            if !super::super::run_inputs::verify_resources(
                tx,
                self.run,
                self.agent,
                &self.outputs.values().cloned().collect::<Vec<_>>(),
                receipt["output"].as_object().ok_or(INVALID)?,
            )
            .await
            .map_err(storage)?
            {
                return Err(INVALID);
            }
            let updated=sqlx::query("UPDATE public.process_node_runs SET context=jsonb_set(context,'{activity_result}',$2) WHERE id=$1 AND context->>'activity_result' IS NULL AND context#>>'{activity_question,status}' IS DISTINCT FROM 'pending'")
   .bind(self.node).bind(receipt).execute(&mut **tx).await.map_err(storage)?.rows_affected();
            if updated != 1 {
                return Err(DENIED);
            }
        } else if self.previous != receipt {
            return Err(INVALID);
        }
        Ok(json!({"accepted":true}))
    }
}

pub(crate) async fn owner(tx: &mut Tx<'_>, agent: i32) -> Result<i32, InferenceError> {
    use crate::app::services::native_capabilities as caps;
    let requester = crate::app::agent::lock_manager(tx, agent)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let permissions = crate::core::authorize::lock_granted_codes_in(
        tx, requester, None, &["WORK_EDIT", "PROCESS_LAUNCH", "PROCESS_ADMIN"],
    ).await.map_err(storage)?;
    if !permissions.contains("WORK_EDIT")
        || !(permissions.contains("PROCESS_LAUNCH") || permissions.contains("PROCESS_ADMIN"))
    {
        return Err(DENIED);
    }
    caps::process_tool_access(tx, agent, &caps::PROCESS_COMPLETE).await?;
    Ok(requester)
}
