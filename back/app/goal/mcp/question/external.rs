//! Direct Matrix questions use the same authenticated inbox and delivery journal
//! as conversations. Persist the destination before any provider I/O.
use super::*;
use crate::{
    app::messenger::{
        external_delivery::resolve_anchor,
        external_ingress::{
            Scope as Channel,
            input::{self, ExternalInput, InputStatus},
        },
    },
    bridge::matrix,
    core::{http::AppState, params::crypto::Encryption},
};
use std::time::Duration;

#[derive(serde::Serialize, sqlx::FromRow)]
pub(super) struct Route {
    pub(super) room: Uuid,
    source: Uuid,
    agent: i32,
    user: i32,
    connection: i32,
    service: i32,
    account: String,
}

impl Route {
    fn channel(&self) -> Channel {
        Channel {
            connection_id: self.connection,
            service_id: self.service,
            agent_id: self.agent,
            protocol: "matrix",
        }
    }

    pub(super) async fn lock(
        tx: &mut Tx<'_>,
        agent: i32,
        work: Uuid,
        s: &Scope,
    ) -> Result<Self, InferenceError> {
        if !crate::app::agent::dialogue::lock_human_dialogue(tx, agent, s.user)
            .await
            .map_err(storage)?
        {
            return Err(DENIED);
        }
        let route = sqlx::query_as::<_,Self>(
            "SELECT m.messenger_room_id AS room,m.id AS source,$1::integer AS agent,u.id AS \"user\",
                m.connection_id AS connection,m.service_id AS service,l.protocol_cursors->>'matrix_account' AS account
             FROM public.work w
             LEFT JOIN public.messenger_interactions i ON to_jsonb(i.id)=w.data#>'{input_request,key}'
             JOIN public.messenger_messages m ON m.connection_id=$2 AND m.user_id=$3
             JOIN public.messenger_rooms r ON r.id=m.messenger_room_id AND r.kind='direct'
             JOIN public.users u ON u.id=m.requester_user_id AND u.is_active AND NOT u.invitation_pending
             JOIN public.messenger_listener_state l ON l.connection_id=m.connection_id
             WHERE w.id=$4 AND u.id=$5 AND m.platform='matrix' AND m.direction='inbound'
               AND m.status='admitted' AND m.deleted_at IS NULL AND m.metadata ? 'rust_external_admitted_round'
               AND l.protocol_cursors->>'matrix_account' IS NOT NULL AND r.deleted_at IS NULL
               AND (NOT w.data ? 'input_request' OR i.metadata->'matrix_source'=to_jsonb(m.id))
             ORDER BY m.created_at DESC,m.id DESC LIMIT 1 FOR SHARE OF u,l")
            .bind(agent).bind(s.account).bind(&s.peer).bind(work).bind(s.user)
            .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        resolve_anchor(tx, route.channel(), route.source)
            .await
            .map_err(|_| DENIED)?;
        Ok(route)
    }

    async fn binding(&self, tx: &mut Tx<'_>, key: &Encryption) -> Result<[u8; 32], InferenceError> {
        let channel = self.channel();
        let anchor = resolve_anchor(tx, channel, self.source)
            .await
            .map_err(|_| DENIED)?;
        matrix::admitted_binding(
            tx,
            channel,
            key,
            anchor.room_id(),
            anchor.sender_id(),
            anchor.bot_id(),
        )
        .await
    }

    pub(super) async fn stage(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        title: &str,
        body: &str,
        mut metadata: Value,
    ) -> Result<Uuid, InferenceError> {
        metadata["matrix_source"] = json!(self.source);
        metadata["matrix_delivery"] = json!(id);
        let inserted=sqlx::query(
            "INSERT INTO public.messenger_interactions(id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,
               title,body,options,free_text,metadata,expires_at)
             SELECT $1,$2,'goal_referrer_question',$3,connection_id,service_id,messenger_room_id::text,user_id,
               $4,$5,'[]',true,$6,clock_timestamp()+interval '3650 days'
             FROM public.messenger_messages WHERE id=$7")
            .bind(id).bind(id.simple().to_string()[..12].to_ascii_uppercase()).bind(self.agent)
            .bind(title).bind(body).bind(metadata).bind(self.source)
            .execute(&mut **tx).await.map_err(storage)?;
        if inserted.rows_affected() != 1 {
            return Err(DENIED);
        }
        Ok(self.room)
    }

    pub(super) async fn answer(
        &self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        id: Uuid,
        message: Uuid,
    ) -> Result<String, InferenceError> {
        self.binding(tx, key).await?;
        let live = input::lock_input(tx, self.channel(), message)
            .await
            .map_err(|_| DENIED)?;
        if live.room() != self.room
            || live.requester_user_id() != Some(self.user)
            || !live.is_direct()
        {
            return Err(DENIED);
        }
        sqlx::query_scalar("UPDATE public.messenger_messages m SET status='admitted'
            FROM public.messenger_interactions i,public.messenger_messages p
            WHERE i.id=$1 AND i.metadata->'matrix_answer'=to_jsonb(m.id) AND m.id=$2
              AND m.direction='inbound' AND m.status='received' AND m.user_id=i.user_id
              AND p.connection_id=i.connection_id AND p.service_id=i.service_id AND p.user_id=i.user_id
              AND p.platform='matrix' AND p.direction='outbound' AND p.status='sent' AND p.deleted_at IS NULL
              AND p.messenger_room_id=m.messenger_room_id AND p.remote_message_id=m.reply_to
              AND p.metadata->'native_goal_question'=to_jsonb(i.id)
            RETURNING m.text")
            .bind(id).bind(message).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)
    }
}

/// Reserve only explicit replies. Replayed events and late replies to a closed
/// question must not also start a conversation round.
pub(crate) async fn capture(
    tx: &mut Tx<'_>,
    channel: Channel,
    input: &ExternalInput,
) -> Result<bool, sqlx::Error> {
    let Some(id)=sqlx::query_scalar::<_,Uuid>(
        "SELECT i.id FROM public.messenger_messages m
         JOIN public.messenger_messages p ON p.remote_message_id=m.reply_to AND p.connection_id=m.connection_id
           AND p.service_id=m.service_id AND p.messenger_room_id=m.messenger_room_id AND p.user_id=m.user_id
           AND p.direction='outbound' AND p.platform='matrix' AND p.status='sent' AND p.deleted_at IS NULL
         JOIN public.messenger_interactions i ON i.connection_id=p.connection_id AND i.agent_id=$2
           AND i.user_id=p.user_id AND i.room_id=p.messenger_room_id::text AND i.service_id=p.service_id
           AND i.kind='goal_referrer_question' AND i.metadata ? 'matrix_source'
           AND (p.metadata->'native_goal_question'=to_jsonb(i.id)
             OR p.metadata#>'{rust_external_delivery/v1,delivery_id}'=i.metadata->'matrix_delivery')
         WHERE m.id=$1 AND m.direction='inbound' FOR NO KEY UPDATE OF i")
        .bind(input.id()).bind(channel.agent_id).fetch_optional(&mut **tx).await? else {return Ok(false)};
    if input.status() == InputStatus::Received
        && !input.is_stale()
        && input.requester_user_id().is_some()
        && !input.text().trim().is_empty()
        && input.text().chars().count() <= 8000
        && crate::core::editorial::safe_text(input.text())
        && !messenger::external_ingress::push::has_media(tx, channel, input.id()).await?
    {
        sqlx::query("UPDATE public.messenger_interactions i SET metadata=metadata||jsonb_build_object('matrix_answer',$2::uuid)
             FROM public.work w WHERE i.id=$1 AND i.status='PENDING' AND NOT i.metadata ? 'matrix_answer'
               AND i.metadata->'work_id'=to_jsonb(w.id) AND w.requester_user_id=$3 AND w.deleted_at IS NULL")
            .bind(id).bind(input.id()).bind(input.requester_user_id()).execute(&mut **tx).await?;
    }
    Ok(true)
}

pub(crate) async fn serve(state: AppState) {
    loop {
        tokio::select! {
            _=state.shutdown.cancelled()=>return,
            result=tokio::time::timeout(Duration::from_secs(110),one(&state))=>{
                match result {
                    Ok(Ok(true))=>continue,
                    Ok(Ok(false))=>{},
                    _=>tracing::warn!("Matrix Goal interaction awaits reconciliation"),
                }
            }
        }
        tokio::select! {
            _=state.shutdown.cancelled()=>return,
            _=tokio::time::sleep(Duration::from_secs(1))=>{}
        }
    }
}

async fn one(state: &AppState) -> Result<bool, InferenceError> {
    let key = state.encryption.as_deref().ok_or(DENIED)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let candidate=sqlx::query_as::<_,(Uuid,Uuid,i32,String,String,Option<Uuid>,Option<Uuid>)>(
        "SELECT i.id,w.id,i.agent_id,i.title,i.body,(i.metadata->>'matrix_delivery')::uuid,(i.metadata->>'matrix_answer')::uuid
         FROM public.messenger_interactions i JOIN public.work w ON i.metadata->'work_id'=to_jsonb(w.id)
         JOIN public.work c ON i.metadata->'await_work_id'=to_jsonb(c.id) AND c.parent_id=w.id AND c.source_work_id=w.id
         WHERE i.kind='goal_referrer_question' AND i.status='PENDING' AND i.metadata ? 'matrix_source'
           AND i.metadata ?| ARRAY['matrix_delivery','matrix_answer'] AND i.expires_at>clock_timestamp()
           AND (i.metadata->>'matrix_retry_at' IS NULL OR (i.metadata->>'matrix_retry_at')::timestamptz<=clock_timestamp())
           AND w.status='DISPATCH' AND w.paused AND w.lease_token IS NULL AND w.deleted_at IS NULL
           AND c.status='DISPATCH' AND c.paused AND c.deleted_at IS NULL AND c.message_platform='matrix'
           AND w.data#>'{input_request,key}'=to_jsonb(i.id) AND c.message_group_id=i.room_id
         ORDER BY i.created_at,i.id LIMIT 1 FOR NO KEY UPDATE OF i SKIP LOCKED")
        .fetch_optional(&mut *tx).await.map_err(storage)?;
    let Some((id, work, agent, title, body, delivery, answer)) = candidate else {
        return Ok(false);
    };
    if super::super::super::windows::paused(&mut tx)
        .await
        .map_err(storage)?
    {
        return Ok(false);
    }
    // Back off before revalidation so one revoked account cannot starve others.
    sqlx::query("UPDATE messenger_interactions SET metadata=metadata||jsonb_build_object('matrix_retry_at',clock_timestamp()+interval '2 minutes') WHERE id=$1")
        .bind(id).execute(&mut *tx).await.map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    if let Some(message) = answer
        && delivery.is_none()
    {
        Box::pin(wait::matrix_answer(&state.pool, &mut tx, key, id, message))
            .await
            .map_err(|_| DENIED)?;
        tx.commit().await.map_err(storage)?;
        return Ok(true);
    }
    let delivery = delivery.ok_or(DENIED)?;
    let q = Question::lock(&mut tx, work, agent, false, 2).await?;
    let Destination::Matrix(route) = &q.recipient else {
        return Err(DENIED);
    };
    let valid=sqlx::query_scalar::<_,bool>("SELECT true FROM messenger_interactions
        WHERE id=$1 AND status='PENDING' AND metadata->'native_referrer'=$2 AND metadata->'matrix_delivery'=to_jsonb($3::uuid)
          AND room_id=$4 AND body=$5 AND title=$6 FOR SHARE")
        .bind(id).bind(json!(q.signature())).bind(delivery).bind(route.room.to_string()).bind(&body).bind(&title)
        .fetch_optional(&mut *tx).await.map_err(storage)?;
    if !q.scope.active || valid != Some(true) {
        return Err(DENIED);
    }
    let proof = route.binding(&mut tx, key).await?;
    tx.commit().await.map_err(storage)?;
    let text = format!(
        "{title} · #{}\n{body}",
        id.simple().to_string()[..12].to_ascii_uppercase()
    );
    let sent =
        matrix::reply_to_admitted(state, route.channel(), route.source, delivery, &text, proof)
            .await
            .map_err(|_| DENIED)?;
    let [message] = sent.as_slice() else {
        return Err(DENIED);
    };
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let linked=sqlx::query("WITH prompt AS (
        UPDATE messenger_messages SET metadata=metadata||jsonb_build_object('native_goal_question',$1::uuid)
        WHERE id=$2 AND status='sent' AND messenger_room_id=$3 AND metadata#>'{rust_external_delivery/v1,delivery_id}'=to_jsonb($4::uuid)
        RETURNING id)
        UPDATE messenger_interactions SET metadata=metadata-'matrix_delivery'-'matrix_retry_at',
          prompt_message_id=coalesce(prompt_message_id,prompt.id::text)
        FROM prompt WHERE messenger_interactions.id=$1 AND metadata->'matrix_delivery'=to_jsonb($4::uuid)
          AND status='PENDING'")
        .bind(id).bind(message).bind(route.room).bind(delivery).execute(&mut *tx).await.map_err(storage)?;
    if linked.rows_affected() != 1 {
        return Err(DENIED);
    }
    tx.commit().await.map_err(storage)?;
    Ok(true)
}
