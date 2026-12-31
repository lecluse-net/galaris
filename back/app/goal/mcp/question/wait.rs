use super::*;
use crate::{
    app::{
        messenger::native_input::Target,
        orchestration::work::{LaunchError, native_text},
    },
    core::crypto::Encryption,
};
use sqlx::PgPool;

#[derive(sqlx::FromRow)]
struct Wait {
    id: Uuid,
    work: Uuid,
    child: Uuid,
    agent: i32,
    room: String,
    body: String,
    prompt: Uuid,
    signature: Value,
}
async fn load(
    tx: &mut Tx<'_>,
    id: Uuid,
    anchor: Option<Uuid>,
) -> Result<(Question, Wait), InferenceError> {
    // Older reminders only carry the interaction ID and numbered message key.
    let wait:Wait=sqlx::query_as(
 "SELECT i.id,w.id AS work,c.id AS child,w.agent_id AS agent,i.room_id AS room,i.body,m.id AS prompt,i.metadata->'native_referrer' AS signature
 FROM public.messenger_interactions i JOIN public.messenger_messages m ON m.id=CASE WHEN pg_input_is_valid(i.prompt_message_id,'uuid')
    THEN i.prompt_message_id::uuid END AND m.id::text=i.prompt_message_id
 JOIN public.work w ON w.id=CASE WHEN pg_input_is_valid(i.metadata->>'work_id','uuid')
    THEN (i.metadata->>'work_id')::uuid END AND i.metadata->'work_id'=to_jsonb(w.id)
 JOIN public.work c ON c.id=CASE WHEN pg_input_is_valid(i.metadata->>'await_work_id','uuid')
    THEN (i.metadata->>'await_work_id')::uuid END AND i.metadata->'await_work_id'=to_jsonb(c.id) AND c.parent_id=w.id AND c.source_work_id=w.id AND c.goal_id=w.goal_id
 WHERE i.id=$1 AND i.kind='goal_referrer_question' AND i.status='PENDING' AND i.free_text AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
 AND i.agent_id=w.agent_id AND i.connection_id=c.messenger_connection_id AND i.room_id=c.message_group_id
 AND i.metadata->'goal_id'=to_jsonb(w.goal_id) AND m.user_id=i.user_id
 AND ((m.platform='internal' AND m.status='accepted' AND i.user_id='user:'||w.requester_user_id::text)
   OR (m.platform=ANY($3::text[]) AND m.status IN ('sent','delivered','read') AND i.metadata ? (m.platform||'_source')))
 AND m.messenger_room_id::text=i.room_id AND m.deleted_at IS NULL AND m.direction='outbound'
 AND m.metadata->'native_goal_question'=to_jsonb(i.id) AND m.service_id=i.service_id AND m.connection_id=i.connection_id
 AND ($2::uuid IS NULL OR m.id=$2 OR EXISTS (
    SELECT FROM public.messenger_messages r
    WHERE r.id=$2 AND r.connection_id=i.connection_id AND r.service_id=i.service_id
      AND r.messenger_room_id=m.messenger_room_id AND r.platform=m.platform AND r.user_id=i.user_id
      AND r.sender_messenger_user_id=m.sender_messenger_user_id AND r.messenger_user_id=m.messenger_user_id
      AND r.direction='outbound' AND r.status='accepted' AND r.deleted_at IS NULL
      AND r.metadata->'native_goal_question'=to_jsonb(i.id)
      AND r.remote_message_id='goal-referrer:'||i.id::text||':'||(r.metadata->>'reminder_number')
      AND ((r.reply_to=m.remote_message_id AND r.metadata->'interaction_reminder_prompt'=to_jsonb(m.id))
           OR (r.reply_to IS NULL AND NOT r.metadata ? 'interaction_reminder_prompt'))
    FOR SHARE OF r))
 AND w.data#>'{input_request,key}'=to_jsonb(i.id) AND w.data#>'{input_request,await_work_id}'=to_jsonb(c.id)
 AND c.status='DISPATCH' AND c.paused AND c.agent_id=w.agent_id AND c.deleted_at IS NULL AND NOT c.cancel_requested
 AND c.data#>'{awaiting_reply,interaction_id}'=to_jsonb(i.id) AND c.objective=i.body AND i.metadata ? 'native_referrer'
 FOR NO KEY UPDATE OF i,c FOR SHARE OF m")
 .bind(id).bind(anchor).bind(external::PROTOCOLS).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let q = Question::lock(tx, wait.work, wait.agent, false, 2).await?;
    if wait.signature != json!(q.signature()) {
        return Err(DENIED);
    }
    let room = Uuid::parse_str(&wait.room).map_err(|_| DENIED)?;
    q.verify_room(tx, room).await?;
    Ok((q, wait))
}

pub(crate) async fn answer(
    pool: &PgPool,
    tx: &mut Tx<'_>,
    key: &Encryption,
    target: &Target,
    id: Uuid,
    message: Uuid,
    anchor: Option<Uuid>,
    text: &str,
) -> Result<(), LaunchError> {
    let (q, w) = load(tx, id, anchor).await?;
    let s = &q.scope;
    if !matches!(q.recipient, Destination::Chat(_))
        || target.room_id.to_string() != w.room
        || target.agent_id != w.agent
        || target.requester != s.user
        || target.connection_id != s.account
    {
        return Err(LaunchError::Forbidden);
    }
    resume(pool, tx, key, q, w, message, text).await
}

pub(super) async fn external_answer(
    pool: &PgPool,
    tx: &mut Tx<'_>,
    key: &Encryption,
    id: Uuid,
    message: Uuid,
) -> Result<(), LaunchError> {
    let (q, w) = load(tx, id, None).await?;
    let Destination::External(route) = &q.recipient else {
        return Err(LaunchError::Forbidden);
    };
    let text = route.answer(tx, key, id, message).await?;
    resume(pool, tx, key, q, w, message, &text).await
}

async fn resume(
    pool: &PgPool,
    tx: &mut Tx<'_>,
    key: &Encryption,
    q: Question,
    w: Wait,
    message: Uuid,
    text: &str,
) -> Result<(), LaunchError> {
    let s = &q.scope;
    let id = w.id;
    if (!s.active && !s.auto_paused) || super::super::super::windows::paused(tx).await? {
        return Err(LaunchError::Forbidden);
    }
    if text.trim().is_empty() {
        return Err(LaunchError::InvalidInput);
    }
    let clean = delivered_answer(text);
    if !messenger::clarification::resolve_referrer(tx, id, message, text, &clean).await? {
        return Err(LaunchError::Conflict);
    }
    let text = clean.as_str();
    if s.auto_paused {
        sqlx::query("UPDATE public.goals SET status='ACTIVE',pause_reason=NULL,updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1").bind(s.goal).execute(&mut **tx).await?;
        super::super::super::calendar::sync_plan(tx, s.goal, true).await?;
        crate::app::memory::stage_goal_projections(tx, &[s.goal]).await?;
    }
    crate::core::websocket::notify(tx, "goal.update", None, json!({"id":s.goal})).await?;
    referrer::deliver(tx, w.work, id, w.child, &w.body, text).await?;
    if matches!(q.recipient, Destination::Chat(_)) {
        messenger::notify_message(
            tx,
            Uuid::parse_str(&w.room).map_err(|_| LaunchError::Forbidden)?,
            w.prompt,
            false,
        )
        .await?;
    }
    let question = json!({"id":w.id,"question":w.body,"response":text});
    Box::pin(native_text::input::resume(
        pool, tx, key, w.work, w.agent, s.user, &question,
    ))
    .await?;
    Ok(())
}

pub(crate) async fn advance(pool: &PgPool) -> Result<(), InferenceError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(concat!(
        "WITH transport AS (SELECT $1::text[] AS keys), reminders AS (", include_str!("reminders.sql"), ")
         SELECT id FROM reminders WHERE due_at<=statement_timestamp() ORDER BY created_at,id",
    ))
    .bind(external::pending_keys())
    .fetch_all(pool)
    .await
    .map_err(storage)?;
    let mut error = None;
    for id in ids {
        if let Err(failure) = advance_one(pool, id).await {
            error = Some(failure);
        }
    }
    error.map_or(Ok(()), Err)
}

async fn advance_one(pool: &PgPool, id: Uuid) -> Result<(), InferenceError> {
    let mut tx = pool.begin().await.map_err(storage)?;
    if super::super::super::windows::paused(&mut tx)
        .await
        .map_err(storage)?
    {
        return Ok(());
    }
    let (q, w) = match load(&mut tx, id, None).await {
        Ok(v) => v,
        Err(InferenceError::Forbidden) => return Ok(()),
        Err(e) => return Err(e),
    };
    if !q.scope.active {
        return Ok(());
    }
    // Advance the locked child and deliver in the same transaction. A
    // failed delivery rolls back the counter and leaves the reminder due.
    let Some(reminder) = referrer::advance_reminder(&mut tx, w.child, q.scope.reminders)
        .await
        .map_err(storage)?
    else {
        return Ok(());
    };
    match reminder {
        referrer::Reminder::Exhausted => {
            sqlx::query(
                "UPDATE public.goals SET status='PAUSED',next_cycle_at=NULL,
                    pause_reason='REFERRER_NO_RESPONSE',updated_at=clock_timestamp(),
                    revision=revision+1 WHERE id=$1",
            )
            .bind(q.scope.goal)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
            super::super::super::calendar::sync_plan(&mut tx, q.scope.goal, false)
                .await
                .map_err(storage)?;
            crate::core::websocket::notify(
                &mut tx,
                "goal.update",
                None,
                json!({"id":q.scope.goal}),
            )
            .await
            .map_err(storage)?;
            crate::app::memory::stage_goal_projections(&mut tx, &[q.scope.goal])
                .await
                .map_err(storage)?;
        }
        referrer::Reminder::Send(number) => match q.recipient {
            Destination::Chat(_) => {
                messenger::process_choices::remind(&mut tx, w.prompt, id, number).await?
            }
            Destination::External(_) => {
                let delivery = Uuid::new_v5(&id, format!("reminder:{number}").as_bytes());
                sqlx::query("UPDATE messenger_interactions SET metadata=metadata||jsonb_build_object($3::text,$2::uuid) WHERE id=$1")
                    .bind(id).bind(delivery).bind(format!("{}_delivery", q.scope.platform)).execute(&mut *tx).await.map_err(storage)?;
                crate::core::websocket::notify(&mut tx, "goal.referrer", None, Value::Null)
                    .await
                    .map_err(storage)?;
            }
        },
    }
    tx.commit().await.map_err(storage)?;
    Ok(())
}
