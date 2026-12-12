//! A typed dossier is scoped to one direct Chat participant and one immutable
//! local definition. No start job exists before a separate launch decision.
use super::*;
use crate::app::process::{
    execution_plan::{Plan, scalar_reply},
    realtime,
    scheduled_admission::{self as admission, Definition},
};
use sha2::{Digest, Sha256};
use uuid::Uuid;
mod persistence;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    workflow_id: String,
    input: Option<Map<String, Value>>,
    #[serde(default)]
    typed_values: bool,
    start_event_id: Option<String>,
    actor_assignments: Option<Map<String, Value>>,
}

pub(crate) struct Inputs {
    agent: i32,
    user: i32,
    round: Uuid,
    room: Uuid,
    origin: Uuid,
    definition: i32,
    row: Definition,
    plan: Plan,
    graph: Value,
    scope: Value,
    fingerprint: String,
    prior: Value,
    fields: Vec<Value>,
    known: Map<String, Value>,
    proposed: Map<String, Value>,
    message: String,
    pub(crate) prompt: String,
}

fn hash(data: Value) -> String {
    hex::encode(Sha256::digest(data.to_string()))
}
fn normalized(
    fields: &[Value],
    values: Map<String, Value>,
    typed: bool,
) -> Result<Map<String, Value>, InferenceError> {
    values
        .into_iter()
        .map(|(key, value)| {
            let declaration = fields.iter().find(|f| f["name"] == key).ok_or(INVALID)?;
            let typed = scalar_reply(declaration, &value, typed)
                .filter(|v| !v["value"].is_null())
                .ok_or(INVALID)?;
            Ok((key, typed))
        })
        .collect()
}

pub(crate) async fn inputs(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    room: Uuid,
    round: Uuid,
    raw: Value,
) -> Result<Inputs, InferenceError> {
    let args: Arguments = serde_json::from_value(raw).map_err(|_| INVALID)?;
    if args.actor_assignments.is_some_and(|o| !o.is_empty()) || args.workflow_id.trim().is_empty() {
        return Err(INVALID);
    }
    let workflow = args.workflow_id.trim();
    let definition:i32=sqlx::query_scalar("SELECT d.id FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id AND s.code='galaris'
 WHERE d.engine_process_id=$1 AND d.agent_id=$2 AND d.deleted_at IS NULL AND d.code IS NOT NULL AND NOT d.archived FOR SHARE OF d,s")
 .bind(workflow).bind(agent).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let row = admission::visible_definition(tx, agent, definition, false)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let (plan, graph) = Plan::compile(row.xml.as_deref().ok_or(DENIED)?)
        .filter(|(p, g)| p.is_local() && g["schema_version"] == "galaris.bpmn/v2")
        .ok_or(INVALID)?;
    if args.start_event_id.is_some_and(|s| s != plan.start) {
        return Err(INVALID);
    }
    let fields = graph["variables"]
        .as_array()
        .ok_or(DENIED)?
        .iter()
        .filter(|v| plan.selected_inputs().any(|name| v["name"] == *name))
        .cloned()
        .collect::<Vec<_>>();
    if fields.len() != plan.selected_inputs().count() || fields.len() > 80 {
        return Err(DENIED);
    }
    let proposed = normalized(&fields, args.input.unwrap_or_default(), args.typed_values)?;
    let (id, participant, message): (Uuid, String, String) = sqlx::query_as(
        "SELECT m.id,u.external_id,m.text FROM public.conversation_round_messages l
 JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=$1
 JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id AND u.id=m.messenger_user_id
 WHERE l.round_id=$2 AND l.role='input' AND m.direction='inbound' AND m.deleted_at IS NULL
 AND m.requester_user_id=$3 AND m.created_by=$3 AND m.platform='internal' AND m.status='admitted'
 AND u.service_id=m.service_id AND NOT u.is_ai AND u.galaris_user_id=$3 AND u.deleted_at IS NULL
 AND length(trim(m.text)) BETWEEN 1 AND 40000 AND l.consumed_at IS NULL
 AND (SELECT count(*) FROM public.conversation_round_messages WHERE round_id=$2 AND role='input')=1
 AND NOT EXISTS(SELECT FROM public.messenger_interactions i WHERE i.room_id IN ($1::uuid::text,m.room_id)
 AND i.kind='process_human_activity' AND i.status='PENDING' AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp()))
 AND NOT EXISTS(SELECT FROM public.messenger_messages n WHERE n.messenger_room_id=$1
 AND n.direction='inbound' AND n.deleted_at IS NULL AND n.journal_position>m.journal_position)
 FOR SHARE OF l,m,u",
    )
    .bind(room)
    .bind(round)
    .bind(user)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
    let scope = json!([room, agent, user, participant]);
    let fingerprint = hash(json!([
        round,
        id,
        message,
        scope,
        definition,
        row.revision,
        graph
    ]));
    let (origin,prior)=sqlx::query_as::<_,(Uuid,Value)>("SELECT id,process_preparations->$3::text FROM public.conversation_rounds
 WHERE room_id=$1 AND requester_user_id=$2 AND process_preparations->$3::text->'native_scope'=$4
 AND (process_preparations->$3::text->>'run_id' IS NULL OR EXISTS(
   SELECT FROM public.process_runs r WHERE r.id::text=process_preparations->$3::text->>'run_id' AND r.deleted_at IS NULL
   AND (r.status='waiting' OR process_preparations->$3::text->'last_round'=to_jsonb($5::uuid))))
 AND (process_preparations->$3::text->>'status' IN ('ready','collecting') OR process_preparations->$3::text->'last_round'=to_jsonb($5::uuid))
 ORDER BY created_at DESC,id DESC LIMIT 1 FOR SHARE")
 .bind(room).bind(user).bind(workflow).bind(&scope).bind(round).fetch_optional(&mut **tx).await.map_err(storage)?.unwrap_or((round,Value::Null));
    if !prior.is_null()
        && (prior["definition"] != definition || prior["definition_revision"] != row.revision)
    {
        return Err(DENIED);
    }
    let mut known = normalized(
        &fields,
        prior["values"].as_object().cloned().unwrap_or_default(),
        true,
    )?;
    for field in &fields {
        if let Some(default) = field
            .get("default")
            .filter(|v| !v.is_null() && !v["value"].is_null())
        {
            known
                .entry(field["name"].as_str().ok_or(DENIED)?.to_owned())
                .or_insert(default.clone());
        }
    }
    let prompt=json!({"current_human_message":message,"previous_dossier":prior,"workflow_id":row.workflow,
 "label":row.label,"declarations":fields,"known_values":known,"proposed_values":proposed,"binding":fingerprint}).to_string();
    if prompt.len() > 120_000 {
        return Err(INVALID);
    }
    Ok(Inputs {
        agent,
        user,
        room,
        round,
        origin,
        definition,
        row,
        plan,
        graph,
        scope,
        fingerprint,
        prior,
        fields,
        known,
        proposed,
        message,
        prompt,
    })
}

impl Inputs {
    pub(crate) async fn apply(
        mut self,
        tx: &mut Tx<'_>,
        decision: &Value,
    ) -> Result<Value, InferenceError> {
        if decision["action"] == "unrelated" {
            return Ok(json!({"status":"unrelated","started":false,"created":false}));
        }
        let cancel = decision["action"] == "cancel";
        if (!cancel && decision["action"] != "collect")
            || matches!(
                self.prior["status"].as_str(),
                Some("cancelled" | "launched")
            )
        {
            return Err(DENIED);
        }
        let requested = !cancel && decision["launch_requested"] == true;
        if !cancel {
            self.known.extend(std::mem::take(&mut self.proposed));
            self.known.extend(normalized(
                &self.fields,
                decision["values"].as_object().ok_or(INVALID)?.clone(),
                false,
            )?);
        }
        let missing = self
            .plan
            .selected_inputs()
            .filter(|k| !self.known.contains_key(*k))
            .cloned()
            .collect::<Vec<_>>();
        let status = if cancel {
            "cancelled"
        } else if missing.is_empty() && requested {
            "ready"
        } else {
            "collecting"
        };
        let question = decision["question"].as_str().unwrap_or("");
        let revision = self.prior["revision"]
            .as_i64()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(DENIED)?;
        let mut dossier = json!({"native_scope":self.scope,"definition":self.definition,"definition_revision":self.row.revision,
      "request":self.prior["request"].as_str().unwrap_or(&self.message),"last_round":self.round,"status":status,"launch_requested":requested,
      "single_launch":decision["single_launch"]==true,"values":self.known,"input_binding":self.fingerprint,"revision":revision,
      "issues":{},"missing":missing,"question":question,"searches":decision["searches"],"label":self.row.label,"workflow_id":self.row.workflow,
      "start_event_id":self.plan.start});
        let created = self.prior["run_id"].is_null() && requested;
        if created || !self.prior["run_id"].is_null() {
            self.sync(tx, &mut dossier, created).await?;
        }
        self.save(tx, &dossier).await?;
        Ok(
            json!({"status":status,"started":false,"created":created,"origin_round_id":self.origin,"workflow_id":self.row.workflow,"run_id":dossier["run_id"],
      "run_status":dossier["run_status"],"run_revision":dossier["synced_run_revision"],"input":self.known,"missing":missing,"issues":{},"question":question,
      "searches":decision["searches"],"prepared":true,"launch_requested":requested,"start_event_id":self.plan.start,
      "instruction":if status=="ready"{"No activity has started. If available, call process_start_conversation with this workflow_id and omit input."}else{"No activity has started. Respect cancellation. Ask only for missing values or for confirmation."}}),
        )
    }
}

impl Inputs {
    pub(crate) async fn verify(
        &self,
        tx: &mut Tx<'_>,
        started: bool,
        receipt: &Value,
    ) -> Result<(), InferenceError> {
        if receipt["status"] == "unrelated" && !started {
            return Ok(());
        }
        if self.prior["input_binding"] != self.fingerprint
            || self.prior["last_round"] != json!(self.round)
            || self.prior["run_id"] != receipt["run_id"]
            || (started && self.prior["status"] != "launched")
            || (!started && self.prior["values"] != receipt["input"])
        {
            return Err(DENIED);
        }
        if !self.prior["run_id"].is_null() {
            let live=sqlx::query_scalar::<_,bool>("SELECT true FROM public.process_runs WHERE id=$1 AND launcher_agent_id=$2 AND requester_user_id=$3 AND process_id=$4 AND deleted_at IS NULL
      AND input @> $5::jsonb AND launch_snapshot->'native_dossier'=to_jsonb($6::uuid)
      AND launch_snapshot#>'{definition,graph}'=$7 AND (status<>'cancelled' OR $8)
      FOR SHARE")
    .bind(serde_json::from_value::<Uuid>(self.prior["run_id"].clone()).map_err(|_|DENIED)?).bind(self.agent).bind(self.user).bind(self.definition).bind(&self.prior["values"]).bind(self.origin).bind(&self.graph).bind(self.prior["status"]=="cancelled")
    .fetch_optional(&mut **tx).await.map_err(storage)?;
            if live != Some(true) {
                return Err(DENIED);
            }
        }
        Ok(())
    }
}
