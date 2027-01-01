//! An unquoted private observation is committed before inference. Only the
//! original inbox record may be routed, never model-provided text or identity.
use super::*;
use crate::app::messenger::{
    questions::{self, Candidate, Routing, Sender},
    response,
};

async fn candidates(
    tx: &mut Tx<'_>,
    message: Uuid,
    agent: i32,
) -> Result<Vec<Candidate>, sqlx::Error> {
    sqlx::query_as("SELECT i.id,p.id AS prompt,i.reference,i.kind,i.body,i.options,
            coalesce(i.metadata->>'answer_type'='attachment',false) AS attachment
        FROM messenger_messages m JOIN messenger_interactions i
          ON i.room_id=m.messenger_room_id::text AND i.connection_id=m.connection_id
          AND i.service_id=m.service_id AND i.agent_id=$2 AND i.user_id=m.user_id
        JOIN messenger_messages p ON p.id::text=i.prompt_message_id AND p.direction='outbound'
          AND p.metadata->'native_goal_question'=to_jsonb(i.id) AND p.platform=m.platform
          AND p.connection_id=m.connection_id AND p.service_id=m.service_id AND p.user_id=m.user_id
          AND p.messenger_room_id=m.messenger_room_id AND p.deleted_at IS NULL
          AND p.status IN ('sent','delivered','read') AND p.created_at<=m.created_at
        JOIN work w ON to_jsonb(w.id)=i.metadata->'work_id' AND w.agent_id=i.agent_id
          AND w.requester_user_id=m.requester_user_id AND NOT w.cancel_requested AND w.deleted_at IS NULL
        WHERE m.id=$1 AND m.direction='inbound' AND m.reply_to IS NULL AND m.status='received'
          AND m.deleted_at IS NULL AND m.platform=ANY($3::text[])
          AND NOT m.metadata ?| ARRAY['native_goal_reply','question_checked']
          AND i.status='PENDING' AND i.metadata ? (m.platform||'_source')
          AND NOT i.metadata ? (m.platform||'_answer')
          AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
          AND (CASE WHEN i.metadata->>'answer_type'='attachment' THEN EXISTS (
               SELECT FROM messenger_message_files link WHERE link.message_id=m.id)
               ELSE btrim(m.text)<>'' END)
          AND ((i.kind='goal_referrer_question' AND w.data#>'{input_request,key}'=to_jsonb(i.id))
            OR (i.kind='question' AND EXISTS (SELECT FROM work_attempts a WHERE a.work_id=w.id
                AND a.attempt_number=w.attempt_count AND a.status='CLAIMED'
                AND a.data->'pending_question'=to_jsonb(i.id)
                AND (a.lease_token=w.lease_token OR w.data->'parked_question'=to_jsonb(i.id)))))
        ORDER BY i.created_at,i.id")
        .bind(message).bind(agent).bind(PROTOCOLS).fetch_all(&mut **tx).await
}

pub(super) async fn enqueue(
    tx: &mut Tx<'_>,
    channel: Channel,
    live: &ExternalInput,
) -> Result<bool, sqlx::Error> {
    if live.status() != InputStatus::Received
        || live.requester_user_id().is_none()
        || !live.is_direct()
    {
        return Ok(false);
    }
    let status:Option<(bool,bool)>=sqlx::query_as("SELECT metadata ? 'question_matching', metadata ? 'native_goal_reply'
        FROM messenger_messages WHERE id=$1 AND reply_to IS NULL AND NOT metadata ? 'question_checked'")
        .bind(live.id()).fetch_optional(&mut **tx).await?;
    match status {
        None => return Ok(false),
        Some((true, _)) | Some((_, true)) => return Ok(true),
        _ => (),
    }
    if candidates(tx, live.id(), channel.agent_id)
        .await?
        .is_empty()
    {
        return Ok(false);
    }
    sqlx::query("UPDATE messenger_messages SET metadata=metadata||jsonb_build_object('question_matching',$2::integer)
        WHERE id=$1").bind(live.id()).bind(channel.agent_id).execute(&mut **tx).await?;
    crate::core::websocket::notify(tx, "goal.referrer", None, Value::Null).await?;
    Ok(true)
}

async fn scope(tx: &mut Tx<'_>, message: Uuid, agent: i32) -> Result<Channel, InferenceError> {
    let (connection_id, service_id, platform): (i32, i32, String) = sqlx::query_as(
        "SELECT connection_id,service_id,platform
        FROM messenger_messages WHERE id=$1 AND metadata->'question_matching'=to_jsonb($2::integer)
        AND direction='inbound' AND status='received' AND deleted_at IS NULL AND reply_to IS NULL",
    )
    .bind(message)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
    let protocol = PROTOCOLS
        .iter()
        .copied()
        .find(|p| *p == platform)
        .ok_or(DENIED)?;
    Ok(Channel {
        connection_id,
        service_id,
        agent_id: agent,
        protocol,
    })
}

pub(crate) async fn authorize_implicit(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    room: Uuid,
    message: Uuid,
) -> Result<(), InferenceError> {
    let channel = scope(tx, message, agent).await?;
    let live = input::lock_input(tx, channel, message)
        .await
        .map_err(|_| DENIED)?;
    if live.room() != room
        || !live.is_direct()
        || live.requester_user_id() != Some(user)
        || !matches!(
            input::live_contact_authority(tx, channel, &live)
                .await
                .map_err(|_| DENIED)?,
            input::ContactAuthority::Allowed
        )
        || candidates(tx, message, agent)
            .await
            .map_err(storage)?
            .is_empty()
    {
        return Err(DENIED);
    }
    Ok(())
}

async fn route(state: &AppState, message: Uuid, agent: i32) -> Result<(), InferenceError> {
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let channel = scope(&mut tx, message, agent).await?;
    let live = input::lock_input(&mut tx, channel, message)
        .await
        .map_err(|_| DENIED)?;
    let user = live.requester_user_id().ok_or(DENIED)?;
    let rows = candidates(&mut tx, message, agent).await.map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    let result = if rows.is_empty() {
        Routing::Independent
    } else {
        questions::decide(
            state,
            Sender::External { user, message },
            agent,
            live.room(),
            live.text(),
            live.has_attachments(),
            rows,
        )
        .await
        .map_err(storage)?
    };
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let current = input::lock_input(&mut tx, channel, message)
        .await
        .map_err(|_| DENIED)?;
    if scope(&mut tx, message, agent).await? != channel
        || current.requester_user_id() != Some(user)
        || !current.is_direct()
        || current.room() != live.room()
    {
        return Err(DENIED);
    }
    if let Routing::Selected(candidate, option) = result
        && live.text() == current.text()
        && live.has_attachments() == current.has_attachments()
        && matches!(
            input::live_contact_authority(&mut tx, channel, &current)
                .await
                .map_err(|_| DENIED)?,
            input::ContactAuthority::Allowed
        )
        && candidates(&mut tx, message, agent)
            .await
            .map_err(storage)?
            .contains(&candidate)
    {
        let changed=sqlx::query("UPDATE messenger_interactions SET metadata=metadata-($3::text||'_retry_at')-($3::text||'_delivery')||
            jsonb_build_object($3::text||'_answer',$2::uuid) WHERE id=$1 AND status='PENDING'
            AND NOT metadata ? ($3::text||'_answer') AND prompt_message_id=$4")
            .bind(candidate.id).bind(message).bind(channel.protocol).bind(candidate.prompt.to_string())
            .execute(&mut *tx).await.map_err(storage)?;
        if changed.rows_affected() == 1 {
            sqlx::query("UPDATE messenger_messages SET metadata=(metadata-'question_matching')||
                jsonb_build_object('native_goal_reply',$2::uuid,'question_option',$3::text) WHERE id=$1")
                .bind(message).bind(candidate.id).bind(option).execute(&mut *tx).await.map_err(storage)?;
            crate::core::websocket::notify(&mut tx, "goal.referrer", None, Value::Null)
                .await
                .map_err(storage)?;
            return tx.commit().await.map_err(storage);
        }
    }
    // A normal request, failed decision or stale match goes through normal admission once.
    sqlx::query(
        "UPDATE messenger_messages SET metadata=(metadata-'question_matching')||
        jsonb_build_object('question_checked',true) WHERE id=$1",
    )
    .bind(message)
    .execute(&mut *tx)
    .await
    .map_err(storage)?;
    response::request_external(&mut tx, channel, message)
        .await
        .map_err(|_| DENIED)?;
    tx.commit().await.map_err(storage)
}

pub(super) async fn serve(state: &AppState) {
    let mut clock = crate::app::signals::GOAL_REFERRER.clock(Duration::from_secs(1));
    loop {
        tokio::select! {_=state.shutdown.cancelled()=>return,_=clock.tick()=>{}}
        let rows = sqlx::query_as::<_, (Uuid, i32)>(
            "SELECT id,(metadata->>'question_matching')::integer
            FROM messenger_messages WHERE metadata ? 'question_matching' AND direction='inbound'
            AND status='received' AND deleted_at IS NULL ORDER BY created_at,id",
        )
        .fetch_all(&state.pool)
        .await;
        let Ok(rows) = rows else {
            clock.retry();
            continue;
        };
        for (message, agent) in rows {
            tokio::select! {
                _=state.shutdown.cancelled()=>return,
                outcome=route(state,message,agent)=>if outcome.is_err(){
                    tracing::warn!(%message,"External question matching awaits reconciliation");
                    clock.retry();
                }
            }
        }
    }
}
