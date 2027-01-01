//! Translate only server-owned approval records and the native receipt journal.
//! Neither model prose nor a pending authorization is evidence of a mutation.
use super::{StoreError, notify_changed, record_control};
#[cfg(test)]
use super::InferenceStore;
#[cfg(test)]
use crate::{
    app::{
        inference::contracts::InferenceError,
        messenger::choices,
        services::{authorization_read, team_directory::approval::lock_human_privilege},
    },
    core::{crypto::Encryption, user::Actor},
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[cfg(test)]
#[path = "../tests/store/approvals/mod.rs"]
pub(crate) mod tests;

#[derive(Default)]
pub(crate) struct Evidence {
    pub waits: Vec<Value>,
    pub effects: Vec<Value>,
    pub proposals: Vec<Value>,
}

// A Work approval survives a change of physical inference. Only follow the
// transfer made by the Work scheduler, including its exact original model turn.
pub(crate) async fn successor(
    tx: &mut Tx<'_>,
    inference: Uuid,
) -> Result<Option<Uuid>, StoreError> {
    Ok(sqlx::query_scalar(
        "SELECT next.id
         FROM llm_inferences old
         JOIN work_attempts p ON p.id=(old.authority#>>'{origin_claim,claim,attempt_id}')::uuid
             AND p.work_id::text=old.authority->>'source_id'
             AND p.data#>'{native_text,inference_id}'=to_jsonb(old.id)
             AND p.status='WAITING_APPROVAL'
         JOIN work_attempts a ON a.work_id=p.work_id AND a.attempt_number=p.attempt_number+1
             AND a.data->'native_retry_of'=to_jsonb(p.id)
             AND a.data->'native_approval_of'=p.data#>'{native_wait,turn_id}'
         JOIN llm_inferences next ON next.id=(a.data#>>'{native_text,inference_id}')::uuid
             AND next.authority->>'source_kind'='work'
             AND next.authority->'source_id'=old.authority->'source_id'
             AND next.authority#>'{origin_claim,claim,attempt_id}'=to_jsonb(a.id)
             AND next.requester_user_id=old.requester_user_id
             AND next.request->'agent_id'=old.request->'agent_id'
             AND next.request->'run_id'=old.request->'run_id'
             AND next.request->>'purpose'='agent.exec'
         WHERE old.id=$1 AND old.status='paused' AND old.authority->>'source_kind'='work'
             AND old.request->>'purpose'='agent.exec'",
    )
    .bind(inference)
    .fetch_optional(&mut **tx)
    .await?)
}

#[derive(FromRow)]
struct Approval {
    id: Uuid,
    operation: Uuid,
    name: String,
    status: String,
    remember: bool,
    expires_at: Option<DateTime<Utc>>,
    #[cfg(test)]
    reviewer: i32,
    summary: String,
}

// Live approvals bind an individual operation to the exact round or Work
// attempt. A parked Work approval instead carries a separate request UUID.
async fn requests(
    db: &mut PgConnection,
    inference: Uuid,
    attempt: Uuid,
) -> Result<Vec<Approval>, StoreError> {
    Ok(sqlx::query_as(
        "SELECT q.id, q.capability_name AS name, q.status, q.expires_at,
                q.approver_user_id AS reviewer,
                concat(q.capability_name, ' · ', s.code,
                   CASE WHEN q.approver_user_id=i.requester_user_id THEN ' #'||q.connection_id::text END,
                   CASE WHEN q.approver_user_id=i.requester_user_id AND q.context_key LIKE 'work:%'
                          AND w.data#>>'{native_wait,target}' ~ '^[[:alnum:] _#,·-]+$'
                        THEN ' · '||left(w.data#>>'{native_wait,target}',480)
                        WHEN q.approver_user_id=i.requester_user_id AND q.context_key NOT LIKE 'work:%'
                          AND q.preview ~ '^[[:alnum:] _#,·-]+$'
                        THEN ' · '||left(q.preview,480) END) AS summary,
                CASE WHEN q.context_key LIKE 'work:%'
                     THEN (w.data#>>'{native_wait,operation_id}')::uuid ELSE q.id END AS operation,
                (q.context_key NOT LIKE 'work:%' OR
                    (q.remember_configuration_fingerprint IS NOT NULL AND EXISTS (
                        SELECT FROM agents owner
                        JOIN connections account ON account.agent_id=owner.id AND account.active
                        WHERE owner.id=q.agent_id AND account.id=q.connection_id AND account.service_id=q.service_id
                          AND owner.user_id=q.approver_user_id AND owner.deleted_at IS NULL
                    ))) AS remember
           FROM llm_inferences i
           JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
           LEFT JOIN work_attempts w ON i.authority->>'source_kind'='work'
             AND w.id=(i.authority#>>'{origin_claim,claim,attempt_id}')::uuid
             AND w.data#>'{native_text,inference_id}'=to_jsonb(i.id)
             AND w.work_id::text=i.authority->>'source_id'
           JOIN service_action_authorizations q ON q.agent_id=(i.request->>'agent_id')::integer
            AND q.source='mcp' AND q.runtime='internal' AND q.capability_kind='tool'
            AND NOT q.dispatch_expected AND (
               (q.context_key='work:'||w.work_id::text
                AND w.data#>'{native_wait,request_id}'=to_jsonb(q.id)
                AND w.data#>'{native_wait,operation_id}' IS NOT NULL)
               OR (i.authority#>'{approval_batch,attempt}'=to_jsonb(a.id)
                   AND i.authority#>'{approval_batch,settled}'='false'::jsonb
                   AND i.authority#>'{approval_batch,waits}' ? q.id::text
                   AND (q.context_key='native-work:'||w.work_id::text||':'||w.id::text
                       OR (i.authority->>'source_kind'='conversation'
                           AND i.authority#>>'{origin_claim,kind}'='round'
                           AND i.authority#>'{origin_claim,attempt_id}'=to_jsonb(i.id)
                           AND q.context_key='conversation:'||(i.authority#>>'{origin_claim,round_id}')||':'||i.id::text))))
           LEFT JOIN services s ON s.id=q.service_id
          WHERE i.id=$1 AND a.id=$2
            AND (q.status IN ('executing','outcome_unknown')
                OR (i.status IN ('running','paused','queued') AND q.status IN ('pending','approved','denied')
                    AND (i.deadline_at IS NULL OR i.deadline_at>clock_timestamp())
                    AND (q.expires_at IS NULL OR q.expires_at>clock_timestamp())))
          ORDER BY q.created_at,q.id",
    ).bind(inference).bind(attempt).fetch_all(db).await?)
}

fn proposal_id(operation: Uuid) -> Uuid {
    // One prepared native operation corresponds to one proposal. Keep the two
    // namespaces distinct across retry transfers without exposing provider IDs.
    Uuid::new_v5(&operation, b"galaris.native-proposal/v1")
}

impl Evidence {
    fn append(&mut self, operation: Uuid, name: &str, status: &str) {
        let proposal = proposal_id(operation);
        // Tool inputs remain inside the sealed worker transcript.
        self.proposals
            .push(json!({"proposal_id":proposal,"name":name,"arguments":{}}));
        let mut effect = json!({"operation_id":operation,"proposal_id":proposal,
                                "name":name,"status":status});
        if status == "confirmed" {
            effect["receipt_ref"] = json!(Uuid::new_v5(&operation, b"galaris.native-receipt/v1"));
        }
        self.effects.push(effect);
    }

    fn approval(&mut self, row: Approval) {
        let status = match row.status.as_str() {
            "pending" => {
                let mut wait = json!({"kind":"approval","wait_id":row.id,
                    "operation_id":row.operation,"summary":row.summary,"allow_remember":row.remember});
                if let Some(deadline) = row.expires_at {
                    wait["expires_at"] = json!(deadline);
                }
                self.waits.push(wait);
                "pending_approval"
            }
            "denied" => "rejected",
            "approved" => "not_dispatched",
            _ => {
                self.waits.push(json!({"kind":"reconciliation","wait_id":Uuid::new_v5(&row.id,b"reconciliation"),
                                       "operation_id":row.operation}));
                "unknown"
            }
        };
        self.append(row.operation, &row.name, status);
    }
}

pub(crate) async fn evidence(
    db: &mut PgConnection,
    inference: Uuid,
    attempt: Uuid,
) -> Result<Evidence, StoreError> {
    let mut evidence = Evidence::default();
    // trace_tools only records operation identifiers from ToolReceipt values.
    // Work can transfer a settled turn to another attempt. The receiving
    // attempt's own receipt list controls which operations it can attest.
    let settled: Vec<(Uuid,String,String)> = sqlx::query_as(
        "SELECT (tool->>'id')::uuid, tool->>'name', tool->>'status'
           FROM llm_inferences i
           JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.id=$2
           LEFT JOIN work_attempts w ON i.authority->>'source_kind'='work'
              AND w.id=(i.authority#>>'{origin_claim,claim,attempt_id}')::uuid
              AND w.work_id::text=i.authority->>'source_id'
           JOIN llm_calls c ON c.agent_run_id=(i.request->>'run_id')::uuid
              AND c.agent_id=(i.request->>'agent_id')::integer AND c.deleted_at IS NULL
              AND c.status='completed' AND c.finish_reason='tool_calls'
              AND (c.inference_attempt_id=a.id OR c.work_id=w.work_id)
           CROSS JOIN LATERAL jsonb_array_elements(c.tool_calls) WITH ORDINALITY AS t(tool,position)
          WHERE i.id=$1 AND tool->>'status' IN ('completed','rejected')
            AND ((c.purpose='agent.exec' AND c.work_id=w.work_id
                AND (w.data#>'{native_wait,turn_id}'=to_jsonb(c.id)
                 OR w.data#>'{native_tools,effects}' @> jsonb_build_array(
                  jsonb_build_object('operation_id',tool->'id','turn_id',c.id,'tool_name',tool->'name',
                                     'rejected',tool->>'status'='rejected'))))
             OR (i.authority->>'source_kind'='conversation' AND i.authority#>>'{origin_claim,kind}'='round'
                AND i.authority#>'{origin_claim,attempt_id}'=to_jsonb(i.id)
                AND c.conversation_round_id=c.agent_run_id AND c.purpose='conversation.text'))
          ORDER BY c.started_at,c.id,t.position",
    ).bind(inference).bind(attempt).fetch_all(&mut *db).await?;
    for (operation, name, status) in settled {
        evidence.append(
            operation,
            &name,
            if status == "completed" {
                "confirmed"
            } else {
                "rejected"
            },
        );
    }
    for row in requests(db, inference, attempt).await? {
        evidence.approval(row);
    }
    Ok(evidence)
}

/// Services has already locked and decided this request. A decision from
/// Chat or the authorization page must advance the same control revision as
/// respond(), even when an independent user pause blocks execution.
pub(crate) async fn decision_in(
    tx: &mut Tx<'_>,
    wait: Uuid,
    context: &str,
) -> Result<(), StoreError> {
    crate::core::websocket::notify(tx, crate::app::signals::APPROVAL_WAKE, None, serde_json::Value::Null).await?;
    let Some((origin, source)) = context.split_once(':') else {
        return Ok(());
    };
    let run = match origin {
        "conversation" => source
            .split_once(':')
            .and_then(|(_, attempt)| attempt.parse().ok()),
        "work" | "native-work" => {
            let work = source
                .split(':')
                .next()
                .and_then(|id| id.parse::<Uuid>().ok());
            sqlx::query_scalar(
                "SELECT (a.data#>>'{native_text,inference_id}')::uuid
                 FROM work w JOIN work_attempts a ON a.work_id=w.id AND w.attempt_count=a.attempt_number
                 WHERE w.id=$1 AND a.data#>'{native_text,inference_id}' IS NOT NULL
                   AND ((a.data#>'{native_wait,request_id}'=to_jsonb($2::uuid) AND $3='work:'||w.id::text)
                     OR $3='native-work:'||w.id::text||':'||a.id::text)"
            ).bind(work).bind(wait).bind(context).fetch_optional(&mut **tx).await?
        }
        _ => None,
    };
    let Some(run): Option<Uuid> = run else {
        return Ok(());
    };
    let change = sqlx::query(
        "UPDATE llm_inferences i SET revision=revision+1 FROM service_action_authorizations q
          WHERE i.id=$1 AND i.request ? 'run_file' AND i.status IN ('queued','running','paused')
            AND q.id=$2 AND q.context_key=$3 AND q.agent_id=(i.request->>'agent_id')::integer
            AND (($3 LIKE 'work:%' AND i.authority->>'source_kind'='work')
               OR (i.authority#>'{approval_batch,waits}' ? q.id::text
                  AND i.authority#>'{approval_batch,settled}'='false'::jsonb))",
    )
    .bind(run)
    .bind(wait)
    .bind(context)
    .execute(&mut **tx)
    .await?;
    if change.rows_affected() == 1 {
        record_control(tx, run).await?;
        notify_changed(tx, run).await?;
    }
    Ok(())
}

/// Revalidate the live reviewer before reading a receipt as well as before
/// recording a new decision. Services verifies the exact proposal separately.
#[cfg(test)]
pub(crate) async fn authorize_respond(tx: &mut Tx<'_>, actor: &Actor) -> Result<(), &'static str> {
    let role = actor
        .role_id
        .filter(|role| *role > 0 && actor.web_session)
        .ok_or("forbidden")?;
    if lock_human_privilege(tx, actor, role, "PERMISSION_DECIDE")
        .await
        .map_err(|error| error.code())?
    {
        Ok(())
    } else {
        Err("forbidden")
    }
}

#[cfg(test)]
pub(crate) async fn respond(
    tx: &mut Tx<'_>,
    _store: &InferenceStore,
    key: Option<&Encryption>,
    actor: &Actor,
    inference: Uuid,
    wait: Uuid,
    answer: &Value,
) -> Result<(), &'static str> {
    if answer["kind"] == "clarification" {
        // Chat creates clarification interactions only after the Work
        // inference terminates. Its answer opens a new domain attempt.
        return Err("wait_closed");
    }
    if answer["kind"] != "approval" {
        return Err("invalid_request");
    }
    let approved = match answer["decision"].as_str() {
        Some("approve") => true,
        Some("deny") => false,
        _ => return Err("invalid_request"),
    };
    let remember = answer["remember"].as_bool().unwrap_or(false);
    let attempt = sqlx::query_scalar(
        "SELECT a.id FROM llm_inferences i
        JOIN llm_inference_attempts a ON a.inference_id=i.id AND a.number=i.generation
        WHERE i.id=$1",
    )
    .bind(inference)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| "storage")?
    .ok_or("wait_closed")?;
    let request = requests(tx, inference, attempt)
        .await
        .map_err(|_| "storage")?
        .into_iter()
        .find(|r| r.id == wait && r.status == "pending")
        .ok_or("wait_closed")?;
    if request.reviewer != actor.user.id || (remember && !request.remember) {
        return Err("forbidden");
    }
    let scope = authorization_read::Scope {
        viewer: actor.user.id,
        manage_all: false,
    };
    match Box::pin(authorization_read::answer(
        tx, key, scope, actor, wait, approved, remember,
    ))
    .await
    {
        Ok(Some(true)) => {
            choices::sync_authorizations(tx, Some(wait))
                .await
                .map_err(|_| "storage")?;
            Ok(())
        }
        Ok(Some(false)) => Err("wait_closed"),
        Ok(None) | Err(InferenceError::Forbidden) => Err("forbidden"),
        Err(_) => Err("storage"),
    }
}

// Called with the expired inference and attempt locked. Only resume a local
// checkpoint whose paid predecessor has closed and has no later physical call.
// The worker reauthorizes the origin, account, budget and every receipt.
pub(crate) async fn recover_checkpoint(
    tx: &mut Tx<'_>,
    inference: Uuid,
    attempt: Uuid,
) -> Result<bool, StoreError> {
    let count = sqlx::query(
        "UPDATE llm_inferences i SET status='queued',revision=revision+1
           FROM llm_inference_attempts a, llm_calls c
          WHERE i.id=$1 AND a.id=$2 AND a.inference_id=i.id AND a.number=i.generation
            AND i.status='running' AND a.status='running' AND a.lease_expires_at<=clock_timestamp()
            AND i.request ? 'run_file' AND i.authority#>'{approval_batch,attempt}'=to_jsonb(a.id)
            AND c.id=(i.authority#>>'{approval_batch,turn}')::uuid
            AND c.agent_run_id=(i.request->>'run_id')::uuid
            AND c.agent_id=(i.request->>'agent_id')::integer AND c.deleted_at IS NULL
            AND (c.inference_attempt_id=a.id OR
              (i.authority->>'source_kind'='work' AND c.purpose='agent.exec'
               AND i.authority#>'{approval_batch,settled}'='true'::jsonb
               AND EXISTS (SELECT FROM work_attempts w
                 WHERE w.id=(i.authority#>>'{origin_claim,claim,attempt_id}')::uuid
                   AND w.work_id=c.work_id AND w.data->'native_approval_of'=to_jsonb(c.id)
                   AND w.data#>'{native_text,inference_id}'=to_jsonb(i.id)
                   AND w.data#>'{native_tools,effects,-1,turn_id}'=to_jsonb(c.id))))
            AND c.status='completed' AND c.finish_reason='tool_calls'
            AND NOT EXISTS (SELECT FROM llm_calls later WHERE later.inference_attempt_id=a.id
                AND later.id<>c.id AND (later.started_at>=c.started_at OR later.status='running'))",
    )
    .bind(inference)
    .bind(attempt)
    .execute(&mut **tx)
    .await?;
    if count.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE llm_inference_attempts SET status='queued',lease_token=NULL,lease_expires_at=NULL
        WHERE id=$1",
    )
    .bind(attempt)
    .execute(&mut **tx)
    .await?;
    record_control(tx, inference).await?;
    notify_changed(tx, inference).await?;
    Ok(true)
}
