//! Correlate a Goal's child Work with the human input suspension.
use super::*;
use crate::app::inference::contracts::InferenceError;
type Tx<'a> = Transaction<'a, Postgres>;
pub(crate) const OWNER: &str = WORKER;
const DENIED: InferenceError = InferenceError::Forbidden;
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) enum Reminder {
    Exhausted,
    Send(i32),
}

/// The caller has locked and correlated the parent, child and prompt.
/// Claim a due reminder and roll it back with any failed delivery.
pub(crate) async fn advance_reminder(
    db: &mut sqlx::PgConnection,
    child: Uuid,
    limit: i32,
) -> Result<Option<Reminder>, sqlx::Error> {
    let next = sqlx::query_as::<_, (bool, i32)>(
        "WITH due AS (
           SELECT id,(data#>>'{awaiting_reply,reminders_sent}')::integer AS sent
           FROM public.work WHERE id=$1
             AND (data#>>'{awaiting_reply,next_action_at}')::timestamptz<=clock_timestamp()
           FOR UPDATE
         )
         UPDATE public.work w
         SET data=jsonb_set(w.data,'{awaiting_reply}',(w.data->'awaiting_reply') ||
           CASE WHEN due.sent >= $2 THEN jsonb_build_object(
             'next_action_at',NULL,'auto_paused',true,'auto_paused_at',clock_timestamp(),'exhausted',true)
           ELSE jsonb_build_object(
             'reminders_sent',due.sent+1,'last_reminder_at',clock_timestamp(),'send_failures',0,
             'next_action_at',clock_timestamp()+interval '24 hours') END)
         FROM due WHERE w.id=due.id
         RETURNING due.sent >= $2,(w.data#>>'{awaiting_reply,reminders_sent}')::integer",
    )
    .bind(child)
    .bind(limit)
    .fetch_optional(db)
    .await?;
    Ok(next.map(|(exhausted, number)| {
        if exhausted { Reminder::Exhausted } else { Reminder::Send(number) }
    }))
}

pub(crate) async fn stage(
    tx: &mut Tx<'_>,
    work: Uuid,
    id: Uuid,
    child: Uuid,
    room: Uuid,
    account: i32,
    peer: &str,
    platform: &str,
    body: &str,
) -> Result<(), InferenceError> {
    let rows=sqlx::query("WITH parent AS (
    UPDATE public.work SET data=data||jsonb_build_object('input_request',jsonb_build_object('key',$2::uuid,
         'status','pending','request_run_id',data#>'{_agent_run_identity,request_run_id}','await_work_id',$3::uuid))
    WHERE id=$1 AND NOT data ? 'input_request' AND goal_id IS NOT NULL AND lease_owner=$8
      AND lease_token IS NOT NULL AND status='EXEC' AND NOT paused AND NOT cancel_requested AND lease_expires_at>clock_timestamp()
    RETURNING id,agent_id,goal_id,data)
    INSERT INTO public.work(id,label,objective,status,paused,ai,cost,agent_id,goal_id,parent_id,source_work_id,
        messenger_connection_id,message_platform,message_group_id,data,lease_owner)
    SELECT $3,'Awaiting Goal referrer',$7,'DISPATCH',true,false,0,agent_id,goal_id,id,id,
        $5,$9,$4::uuid::text,jsonb_build_object('language',data->'language','pause_reasons',jsonb_build_array('await'),
          'awaiting_reply',jsonb_build_object('kind','goal_referrer','goal_id',goal_id,'peer_user_id',$6::text,'connection_id',$5::integer,
             'room_id',$4,'interaction_id',$2,'interaction_reference',upper(left(replace($2::uuid::text,'-',''),12)),'reminders_sent',0,'next_action_at',clock_timestamp()+interval '24 hours','asked_at',clock_timestamp())),$8 FROM parent")
    .bind(work).bind(id).bind(child).bind(room).bind(account).bind(peer).bind(body).bind(OWNER).bind(platform)
    .execute(&mut **tx).await.map_err(storage)?.rows_affected();
    if rows != 1 {
        return Err(DENIED);
    }
    crate::core::websocket::notify(tx, "task.update", None, json!({"id":child}))
        .await
        .map_err(storage)?;
    Ok(())
}

pub(crate) async fn deliver(
    tx: &mut Tx<'_>,
    work: Uuid,
    id: Uuid,
    child: Uuid,
    body: &str,
    text: &str,
) -> Result<(), InferenceError> {
    let input = json!({"question_id":id,"question":body,"response":text}).to_string();
    let rows=sqlx::query("WITH closed AS (
    UPDATE public.work SET status='SUCCESS',paused=false,feedback=$4,
       execution_result=jsonb_build_object('success',true,'result',$4::text),revision=revision+1,updated_at=clock_timestamp(),
       data=jsonb_set(data-'pause_reasons','{awaiting_reply}',(data->'awaiting_reply')||jsonb_build_object('answered_at',clock_timestamp(),'next_action_at',NULL))
    WHERE id=$3 AND parent_id=$1 AND source_work_id=$1 AND data#>'{awaiting_reply,interaction_id}'=to_jsonb($2::uuid)
      AND paused AND status='DISPATCH' AND NOT cancel_requested AND deleted_at IS NULL AND lease_owner=$6 RETURNING id)
 UPDATE public.work w SET paused=false,data=jsonb_set(data,'{input_request,status}','\"delivered\"')-'pause_reasons'||
     jsonb_build_object('input_context',$5::text),updated_at=clock_timestamp(),revision=revision+1
 WHERE w.id=$1 AND w.status='DISPATCH' AND w.paused AND w.data->'pause_reasons'='[\"input\"]'
   AND w.data#>'{input_request,key}'=to_jsonb($2::uuid) AND w.data#>'{input_request,await_work_id}'=(SELECT to_jsonb(id) FROM closed)
   AND w.data#>>'{input_request,status}'='pending' AND w.goal_id IS NOT NULL AND w.lease_owner=$6 AND w.lease_token IS NULL")
   .bind(work).bind(id).bind(child).bind(text).bind(input).bind(OWNER).execute(&mut **tx).await.map_err(storage)?.rows_affected();
    if rows != 1 {
        return Err(DENIED);
    }
    crate::core::websocket::notify_many(
        tx, "task.update", None, vec![json!({"id":work}), json!({"id":child})],
    )
    .await
    .map_err(storage)
}
