use super::*;

#[derive(sqlx::FromRow)]
pub(super) struct Entry {
    pub(super) node: Uuid,
    run: Uuid,
    attempt: Uuid,
    agent: i32,
    key: String,
    context: Value,
    snapshot: Value,
    data: Value,
    input: Value,
}

const CANDIDATES: &str =
    "FROM public.process_node_attempts a JOIN public.process_node_runs n ON n.id=a.node_run_id
     JOIN public.process_runs r ON r.id=n.run_id
     WHERE r.engine_code='galaris' AND r.engine_metadata#>>'{native,execution_profile}'=$1
       AND ($2::uuid IS NULL OR r.id=$2)";

// Native Work questions are delivered in their admission transaction.
// They still need withdrawal if Work or the parent process is cancelled.
const CLOSE: &str =
    "n.context->>'human_request_sent' IS NOT NULL AND n.context->>'human_request_closed' IS NULL
      AND (n.context->'native_human'=to_jsonb(a.id)
         OR (n.context->'native_work'=to_jsonb(a.work_id) AND n.context#>>'{activity_question,id}' IS NOT NULL))
      AND (n.status<>'waiting' OR r.status IN ('success','error','cancelled') OR r.deleted_at IS NOT NULL
        OR r.engine_metadata#>>'{native,cancel_requested}'='true'
        OR (a.status<>'human_waiting' AND n.context#>>'{activity_question,status}' IS DISTINCT FROM 'pending'))";

const SEND: &str =
    "a.status='human_waiting' AND n.status='waiting' AND r.status='running' AND r.deleted_at IS NULL
      AND n.context->'native_human'=to_jsonb(a.id)
      AND (r.launch_snapshot->>'http_dispatch_runtime'='rust'
           OR ((r.launch_snapshot->>'event_dispatch_runtime'='rust' OR r.launch_snapshot->>'calendar_dispatch_runtime'='rust')
                      AND r.launch_snapshot->'native_scheduled_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'mcp_request'
                      AND r.launch_snapshot->'native_mcp_requester'=to_jsonb(r.requester_user_id)
                      AND r.launch_snapshot->'native_work_requester'=to_jsonb(r.requester_user_id))
               OR (r.launch_snapshot->>'mcp_dispatch_runtime'='rust' AND r.launch_snapshot ? 'native_dossier'
               AND r.launch_snapshot->'native_participant'=to_jsonb(r.requester_user_id)))
      AND coalesce(r.engine_metadata#>>'{native,cancel_requested}','false')='false'
      AND r.engine_metadata#>>'{native,wait_refresh_at}'='infinity'
      AND n.context->>'human_request_sent' IS NULL";

const DUE: &str =
    "CASE WHEN pg_input_is_valid(n.context->>'human_request_retry_at','timestamp with time zone')
          THEN (n.context->>'human_request_retry_at')::timestamptz ELSE a.created_at END";

/// One advisory read avoids two empty claim transactions. Effects always
/// repeat the same predicates under SKIP LOCKED before acting.
pub(super) async fn plan(
    pool: &PgPool,
    only: Option<Uuid>,
) -> Result<(Option<f64>, Option<f64>), sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT extract(epoch FROM min({DUE}) FILTER (WHERE {CLOSE}) - now())::double precision,
                extract(epoch FROM min({DUE}) FILTER (WHERE {SEND}) - now())::double precision
         {CANDIDATES} AND (({CLOSE}) OR ({SEND}))"
    )))
    .bind(PROFILE)
    .bind(only)
    .fetch_one(pool)
    .await
}

pub(super) async fn claim(
    tx: &mut Tx<'_>,
    only: Option<Uuid>,
    close: bool,
) -> Result<Vec<Entry>, sqlx::Error> {
    let (columns, condition) = if close {
        ("'{}'::jsonb AS input,'{}'::jsonb AS snapshot,'{}'::jsonb AS data", CLOSE)
    } else {
        ("a.input,r.launch_snapshot AS snapshot,r.data || coalesce(r.engine_metadata->'native'->'iteration_inputs',jsonb_build_object()) AS data", SEND)
    };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT n.id AS node,n.node_key AS key,n.context,a.id AS attempt,
                r.id AS run,r.launcher_agent_id AS agent,{columns}
         {CANDIDATES} AND {condition} AND {DUE}<=now()
         ORDER BY {DUE},a.created_at,a.id LIMIT 20 FOR UPDATE OF r,n,a SKIP LOCKED"
    )))
    .bind(PROFILE)
    .bind(only)
    .fetch_all(&mut **tx)
    .await
}

impl Entry {
    pub(super) async fn apply(&self, tx: &mut Tx<'_>, close: bool) -> Result<bool, sqlx::Error> {
        if close {
            return self.withdraw(tx).await;
        }
        let graph = &self.snapshot["definition"]["graph"];
        if !native_launch::interactive(&self.snapshot) {
            return Ok(false);
        }
        let Some(plan) = Plan::in_run(&self.snapshot, self.run, self.agent) else {
            return Ok(false);
        };
        let Some(spec) = plan.human_decision(&self.key, &self.data) else {
            return Ok(false);
        };
        let user = spec.assigned_user_id;
        if self.context["human_user_id"] != user
            || self.context["human_question_text"] != spec.prompt
            || self.context["human_title"] != spec.title
            || self.input.as_object() != Some(&spec.inputs)
            || !native_launch::still_allowed(tx, self.run, &self.snapshot, true).await?
        {
            return Ok(false);
        }
        let Ok(recipient) = Recipient::admit(tx, self.agent, user).await else {
            return Ok(false);
        };
        let language = crate::core::user::lock_active_language(tx, user)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        let outputs = if spec.binary {
            json!([{"name":"decision","type":"bool","nullable":false}])
        } else if graph["schema_version"] == "galaris.bpmn/v1" {
            Value::Null
        } else {
            let Some(activity) = crate::app::process::execution_plan::iteration::activity(graph,&self.key)
            else {
                return Ok(false);
            };
            let mut fields = Vec::new();
            for name in activity["outputs"].as_array().into_iter().flatten() {
                let Some(field) = graph["variables"]
                    .as_array()
                    .and_then(|vars| vars.iter().find(|v| v["name"] == *name))
                else {
                    return Ok(false);
                };
                fields.push(field.clone());
            }
            Value::Array(fields)
        };
        let metadata = json!({"assigned_user_id":user,"attempt_id":self.attempt,"run_id":self.run,
            "input":self.input,"outputs":outputs,"files":[],"decision":spec.binary,"partial":!spec.binary && !outputs.is_null(),
            "native_human":true,"language":language,"question_id":null});
        let body = if spec.binary {
            spec.prompt.to_string()
        } else {
            let hint = match language.as_str() {
                "fr" => "Répondez dans cette conversation.",
                "zh" => "请在此对话中回复。",
                _ => "Reply in this conversation.",
            };
            format!("{}\n\n{hint}", spec.prompt)
        };
        let Ok(room) = recipient
            .send(tx, self.attempt, spec.title, &body, metadata)
            .await
        else {
            return Ok(false);
        };
        sqlx::query(
            "UPDATE public.process_node_runs SET context=(context-'human_request_retry_at')||
            jsonb_build_object('human_request_sent',$2::uuid,'human_request_delivery',
              jsonb_build_object('room_id',$3::uuid,'sent_at',clock_timestamp())) WHERE id=$1",
        )
        .bind(self.node)
        .bind(self.attempt)
        .bind(room)
        .execute(&mut **tx)
        .await?;
        realtime::updated(tx, self.run, Status::Running).await?;
        Ok(true)
    }

    async fn withdraw(&self, tx: &mut Tx<'_>) -> Result<bool, sqlx::Error> {
        let id = if self.context["native_human"] == json!(self.attempt) {
            self.attempt
        } else if let Ok(question) =
            serde_json::from_value::<Uuid>(self.context["activity_question"]["id"].clone())
        {
            question
        } else {
            return Ok(false);
        };
        // A Chat submission may hold this row and be waiting for our run.
        // Keep the closure outstanding for a later retry in that case.
        if !process_choices::withdraw_human(
            tx,
            id,
            self.agent,
            self.attempt,
            self.run,
            self.context["human_request_delivery"]["room_id"].as_str(),
        )
        .await?
        {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE public.process_node_runs SET context=(context-'human_request_retry_at')||jsonb_build_object(
            'human_request_closed',clock_timestamp()) WHERE id=$1",
        )
        .bind(self.node)
        .execute(&mut **tx)
        .await?;
        Ok(true)
    }
}
