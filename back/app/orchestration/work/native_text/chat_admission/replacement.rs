//! An explicit successor can start immediately only once a locked predecessor
//! is demonstrably stopped. A running tree needs separate coordination.
use super::*;

pub(crate) async fn confirm(
    db: &mut Tx<'_>,
    work: Uuid,
    old: Uuid,
    revision: i32,
    user: i32,
) -> Result<(), LaunchError> {
    let prior=sqlx::query_as::<_,(String,Option<serde_json::Value>)>(
        concat!("SELECT p.status::text,p.data->'_agent_run_identity'
        FROM public.work w JOIN public.work p ON p.id=$2
        JOIN public.conversation_work_links l ON l.work_id=p.id
        WHERE w.id=$1 AND w.status='CREATE' AND w.source_work_id IS NULL AND w.parent_id IS NULL
          AND p.id<>w.id AND p.revision=$3 AND p.deleted_at IS NULL AND p.parent_id IS NULL
          AND p.lease_owner=$4 AND p.lease_token IS NULL AND p.lease_expires_at IS NULL
          AND p.next_attempt_at IS NULL AND NOT p.cancel_requested AND NOT p.paused
          AND p.agent_id=w.agent_id AND p.requester_user_id=w.requester_user_id
          AND p.messenger_connection_id=w.messenger_connection_id AND p.message_group_id=w.message_group_id
          AND p.goal_id IS NULL AND p.project_task_id IS NULL AND p.plan IS NULL
          AND p.contact_memory_item_id IS NOT DISTINCT FROM w.contact_memory_item_id
          AND (p.topic_id IS NOT DISTINCT FROM w.topic_id OR ",
          crate::app::dream::live::topic_at_admission!("p.topic_id", "p.messenger_message_id", "l.round_id"),
          " IS NOT DISTINCT FROM w.topic_id)
          AND p.requester_agent_id IS NULL AND p.message_platform='internal'
          AND p.data->>'origin'='conversation' AND l.action_key=p.data->>'conversation_action_key'
          AND p.data->'conversation_round_id'=to_jsonb(l.round_id)
          AND l.action_key ~ '^(direct-submit|submit|replace):[0-9a-f]{32}$'
          AND l.notification_lease_token IS NULL AND l.notification_lease_expires_at IS NULL
          AND NOT p.data ?| ARRAY['_replacement_successor','awaiting_reply','authorization_requests','native_retry']
          AND NOT EXISTS(SELECT FROM public.work c WHERE c.parent_id=p.id OR c.source_work_id=p.id)
          AND NOT EXISTS(SELECT FROM public.work_attempts a WHERE a.work_id=p.id AND (a.finished_at IS NULL
               OR a.status IN ('CLAIMED','WAITING_APPROVAL','WAITING_CHILDREN') OR a.data ? 'native_external'))
          AND ((p.status='CREATE' AND p.attempt_count=0 AND l.notification_state='IDLE')
             OR (p.status IN ('SUCCESS','ERROR') AND l.notification_state IN ('DELIVERED','SKIPPED')
                 AND (p.attempt_count=0 OR EXISTS (SELECT FROM public.work_attempts a WHERE a.work_id=p.id
                      AND a.attempt_number=p.attempt_count AND a.status IN ('SUCCESS','ERROR','CANCELLED')
                      AND a.worker_id=$4 AND a.data->'native_chat_work_link'=to_jsonb(l.id)
                      AND a.finished_at IS NOT NULL AND a.retryable IS FALSE))))
        FOR UPDATE OF p,l"))
        .bind(work).bind(old).bind(revision).bind(WORKER)
        .fetch_optional(&mut **db).await?.ok_or(LaunchError::Conflict)?;
    if prior.0 == "CREATE" {
        crate::app::orchestration::work::native_control::cancel_in(
            db,
            old,
            user,
            false,
            revision,
            "Replaced from Chat.",
            true,
        )
        .await?;
    }
    let affected = sqlx::query(
        "UPDATE public.work p SET data=data||jsonb_build_object('_replacement_successor',$1::uuid),
        revision=revision+1,updated_by=$3,updated_at=clock_timestamp()
        WHERE p.id=$2 AND p.status IN ('SUCCESS','ERROR') AND p.lease_token IS NULL",
    )
    .bind(work)
    .bind(old)
    .bind(user)
    .execute(&mut **db)
    .await?;
    if affected.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    let state = json!({"state":"confirmed","completed":prior.0=="SUCCESS","lease_token":null,"run":prior.1});
    let affected=sqlx::query("UPDATE public.work SET source_work_id=$2,
        data=data||jsonb_build_object('_replacement',$3::jsonb||jsonb_build_object('action_key',data->'conversation_action_key'))
        WHERE id=$1 AND source_work_id IS NULL AND status='CREATE' AND lease_token IS NULL")
        .bind(work).bind(old).bind(state).execute(&mut **db).await?;
    if affected.rows_affected() != 1 {
        return Err(LaunchError::Conflict);
    }
    Ok(())
}

pub(crate) async fn confirmed(db: &mut Tx<'_>, work: Uuid, old: Uuid) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_,bool>(
        "SELECT true FROM public.work w JOIN public.work p ON p.id=w.source_work_id
        WHERE w.id=$1 AND p.id=$2 AND p.deleted_at IS NULL AND p.status IN ('SUCCESS','ERROR')
        AND p.agent_id=w.agent_id AND p.requester_user_id=w.requester_user_id
        AND p.messenger_connection_id=w.messenger_connection_id AND p.message_group_id=w.message_group_id
        AND p.data->'_replacement_successor'=to_jsonb(w.id)
        AND w.data->'_replacement'=jsonb_build_object('state','confirmed','completed',p.status='SUCCESS',
            'action_key',w.data->'conversation_action_key','lease_token',null,'run',p.data->'_agent_run_identity')
        AND p.lease_token IS NULL AND p.parent_id IS NULL AND p.plan IS NULL AND p.goal_id IS NULL
        AND p.lease_expires_at IS NULL AND p.next_attempt_at IS NULL AND p.project_task_id IS NULL
        AND NOT p.cancel_requested AND NOT p.paused AND p.message_platform='internal'
        AND NOT EXISTS(SELECT FROM public.work c WHERE c.parent_id=p.id)
        FOR SHARE OF p,w")
        .bind(work).bind(old).fetch_optional(&mut **db).await?==Some(true))
}
