//! Recover submissions signed before the shared scheduler was retired.
//! Never guess a past session's role from today's assignments.
use super::{Encryption, Tx, Uuid, WORKER, json};
use crate::app::orchestration::work::{legacy_recovery, native_create};
use serde_json::Value;

fn ticket(work: Uuid, user: i32, role: i32, key: &Encryption) -> Value {
    // Older clients could supply arbitrary metadata. Bind the server's
    // decision to this exact submission, never to a user-supplied role.
    let proof = key.authenticate(
        b"galaris:work:coexist-submission:v1",
        format!("{work}:{user}:{role}").as_bytes(),
    );
    json!({"user":user, "role":role, "coexist":hex::encode(proof)})
}

#[cfg(test)]
pub(in crate::app::orchestration::work) async fn remember(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
    role: Option<i32>,
    key: Option<&Encryption>,
) -> Result<(), sqlx::Error> {
    let (Some(role), Some(key)) = (role, key) else {
        return Ok(());
    };
    // Preserve the lease owner, phase, pause, revision and scheduler timing.
    sqlx::query(
        "UPDATE public.work SET data=data || jsonb_build_object('native_initial',$3::jsonb)
         WHERE id=$1 AND requester_user_id=$2 AND created_by=$2 AND updated_by=$2
           AND status='CREATE' AND NOT paused AND NOT ai AND lease_owner IS NULL
           AND parent_id IS NULL AND source_work_id IS NULL AND goal_id IS NULL
           AND requester_agent_id IS NULL AND message_platform IS NULL
           AND lifecycle_timing->>'state'='queue' AND NOT (data ? 'pause_reasons')
           AND data - ARRAY['_original_demand','execution_scope','language']='{}'::jsonb
           AND data#>'{execution_scope,grants}'='[]'::jsonb",
    )
    .bind(id)
    .bind(user)
    .bind(ticket(id, user, role, key))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(in crate::app::orchestration::work) fn role(
    id: Uuid,
    user: i32,
    value: &Value,
    key: Option<&Encryption>,
) -> Option<i32> {
    let role = i32::try_from(value["role"].as_i64()?).ok()?;
    (ticket(id, user, role, key?) == *value).then_some(role)
}

/// Called under the auto-claim lock or by a human launch in the same
/// transaction. The canonical launch still checks the agent, project, model,
/// capacity and budget. A rejected launch cannot leave a partial takeover.
pub(in crate::app::orchestration::work::native_text) async fn adopt(
    tx: &mut Tx<'_>,
    id: Uuid,
    user: i32,
) -> Result<bool, sqlx::Error> {
    let Some((objective,data,paused,revision)) = sqlx::query_as::<_,(String,Value,bool,i32)>(
        "SELECT w.objective,w.data,w.paused,w.revision FROM public.work w
         WHERE w.id=$1 AND w.status='CREATE' AND w.lease_owner IS NULL
           AND w.requester_user_id=$2 AND w.created_by=$2 AND w.updated_by=$2 AND w.revision>=1
           AND NOT w.ai AND NOT w.auto_approve AND NOT w.cancel_requested AND w.deleted_at IS NULL
           AND w.lease_token IS NULL AND w.lease_expires_at IS NULL AND w.next_attempt_at IS NULL
           AND w.attempt_count=0 AND w.consecutive_failures=0 AND w.cost=0 AND w.last_error IS NULL
           AND w.feedback IS NULL AND w.dispatch_result IS NULL AND w.execution_result IS NULL
           AND w.objective IS NOT NULL AND w.objective_media_type='text/html' AND w.objective_legacy_source IS NULL
           AND w.effort='standard' AND w.parent_id IS NULL AND w.source_work_id IS NULL
           AND w.goal_id IS NULL AND w.requester_agent_id IS NULL AND w.topic_id IS NULL
           AND w.contact_memory_item_id IS NULL AND w.plan IS NULL AND w.message_platform IS NULL
           AND w.message_group_id IS NULL AND w.messenger_connection_id IS NULL AND w.messenger_message_id IS NULL
           AND (w.messages IS NULL OR w.messages='[]'::jsonb)
           AND w.lifecycle_timing->>'phase'='CREATE'
           AND w.lifecycle_timing->>'state' IN ('user_pause','queue')
           AND w.lifecycle_timing->'phases'='{}'::jsonb AND w.lifecycle_timing->'seconds'='{}'::jsonb
           AND w.lifecycle_timing->>'enqueued_at' IS NOT NULL AND w.lifecycle_timing->>'until' IS NULL
           AND jsonb_typeof(w.data)='object'
           AND NOT EXISTS(SELECT FROM public.work_attempts WHERE work_id=w.id)
         FOR UPDATE OF w",
    ).bind(id).bind(user).fetch_optional(&mut **tx).await? else { return Ok(false) };
    // A human may edit an untouched draft before manually starting it. The
    // automatic selector only considers the initial submission (revision 1).
    let Some(scope_revision) = data["execution_scope"]["revision"]
        .as_i64()
        .filter(|n| (1..=i64::from(revision)).contains(n))
    else {
        return Ok(false);
    };
    let mut expected = json!({"_original_demand":objective,"language":data["language"],
        "execution_scope": native_create::draft_scope(id,&objective,scope_revision)});
    if paused {
        expected["pause_reasons"] = json!(["user"]);
    }
    if let Some(ticket) = data.get("native_initial") {
        expected["native_initial"] = ticket.clone();
    }
    if data != expected || !matches!(data["language"].as_str(), Some("en" | "fr" | "zh")) {
        return Ok(false);
    }
    // Even an orphaned inference lacking a WorkAttempt can represent a
    // previous dispatch. Never turn its objective into a fresh execution.
    if !legacy_recovery::no_effect(tx, id).await? {
        return Ok(false);
    }
    let acquired = sqlx::query(
        "UPDATE public.work w SET lease_owner=$2,data=data-'native_initial'
         WHERE w.id=$1 AND w.lease_owner IS NULL",
    )
    .bind(id)
    .bind(WORKER)
    .execute(&mut **tx)
    .await?;
    Ok(acquired.rows_affected() == 1)
}
