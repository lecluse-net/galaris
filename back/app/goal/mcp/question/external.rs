//! Direct external questions use the same authenticated inbox and delivery journal
//! as conversations. Persist the destination before any provider I/O.
use super::*;
use crate::{
    app::messenger::{
        external_delivery::resolve_referrer,
        external_ingress::{
            Scope as Channel,
            input::{self, ExternalInput, InputStatus},
        },
    },
    bridge::{matrix, nextcloud::talk, one_bot, telegram::live as telegram, whatsapp},
    core::{http::AppState, params::crypto::Encryption},
};
use std::time::Duration;
mod polling;

#[derive(serde::Serialize, sqlx::FromRow)]
pub(super) struct Route {
    pub(super) room: Uuid,
    source: Uuid,
    agent: i32,
    user: i32,
    connection: i32,
    service: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    telegram_bot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    whatsapp_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    talk_base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    one_bot_platform: Option<String>,
}

impl Route {
    fn channel(&self) -> Channel {
        Channel {
            connection_id: self.connection,
            service_id: self.service,
            agent_id: self.agent,
            protocol: if self.one_bot_platform.is_some() {
                "one_bot"
            } else if self.talk_base.is_some() {
                "nextcloud_talk"
            } else if self.whatsapp_number.is_some() {
                "whatsapp"
            } else if self.telegram_bot.is_some() {
                "telegram"
            } else {
                "matrix"
            },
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
                m.connection_id AS connection,m.service_id AS service,CASE WHEN m.platform='matrix' THEN l.protocol_cursors->>'matrix_account' END AS account,
                CASE WHEN m.platform='telegram' THEN l.protocol_cursors->>'telegram_bot' END AS telegram_bot,
                CASE WHEN m.platform='whatsapp' THEN m.metadata->>'recipient_id' END AS whatsapp_number,
                CASE WHEN m.platform='nextcloud_talk' THEN rtrim(btrim(service.messenger_config#>>'{settings,base_url}'),'/') END AS talk_base,
                CASE WHEN m.platform='one_bot' THEN service.messenger_config#>>'{settings,platform}' END AS one_bot_platform
             FROM public.work w
             LEFT JOIN public.messenger_interactions i ON to_jsonb(i.id)=w.data#>'{input_request,key}'
             JOIN public.messenger_messages m ON m.connection_id=$2 AND m.user_id=$3
             JOIN public.services service ON service.id=m.service_id
             JOIN public.messenger_rooms r ON r.id=m.messenger_room_id AND r.kind='direct'
             JOIN public.users u ON u.id=m.requester_user_id AND u.is_active AND NOT u.invitation_pending
             LEFT JOIN LATERAL (SELECT protocol_cursors FROM public.messenger_listener_state
                WHERE connection_id=m.connection_id FOR SHARE) l ON true
             WHERE w.id=$4 AND u.id=$5 AND m.platform=$6 AND m.direction='inbound'
               AND m.deleted_at IS NULL AND ((m.status='admitted' AND m.metadata ? 'rust_external_admitted_round')
                    OR (m.platform='one_bot' AND m.status='received' AND m.metadata ? 'rust_external_observation'
                        AND m.reply_to IS NULL AND service.messenger_config#>>'{settings,platform}' IS NOT NULL)
                    OR (m.platform='nextcloud_talk' AND m.status='received' AND m.remote_message_id ~ '^[1-9][0-9]*$'
                        AND NOT m.metadata ? 'native_goal_reply' AND service.messenger_config#>>'{settings,base_url}' IS NOT NULL))
               AND (CASE WHEN m.platform IN ('whatsapp','nextcloud_talk','one_bot') THEN m.metadata->>'recipient_id'
                    ELSE l.protocol_cursors->>($7::text) END) IS NOT NULL AND r.deleted_at IS NULL
               AND (NOT w.data ? 'input_request' OR i.metadata->(m.platform||'_source')=to_jsonb(m.id))
             ORDER BY m.created_at DESC,m.id DESC LIMIT 1 FOR SHARE OF u")
            .bind(agent).bind(s.account).bind(&s.peer).bind(work).bind(s.user).bind(&s.platform)
            .bind(match s.platform.as_str() {
                "matrix" => "matrix_account",
                "telegram" => "telegram_bot",
                "whatsapp" | "nextcloud_talk" | "one_bot" => "recipient_id",
                _ => return Err(DENIED),
            })
            .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        resolve_referrer(tx, route.channel(), route.source)
            .await
            .map_err(|_| DENIED)?;
        Ok(route)
    }

    async fn binding(&self, tx: &mut Tx<'_>, key: &Encryption) -> Result<[u8; 32], InferenceError> {
        let channel = self.channel();
        let anchor = resolve_referrer(tx, channel, self.source)
            .await
            .map_err(|_| DENIED)?;
        if let Some(platform) = &self.one_bot_platform {
            return one_bot::proof(tx, channel, key, platform, &anchor)
                .await
                .map_err(|_| DENIED);
        }
        if let Some(base) = &self.talk_base {
            return talk::binding(tx, channel, key, base, &anchor)
                .await
                .map_err(|_| DENIED);
        }
        if channel.protocol == "whatsapp" {
            return whatsapp::admitted_binding(
                tx,
                channel,
                key,
                anchor.room_id(),
                anchor.sender_id(),
                anchor.bot_id(),
            )
            .await
            .map_err(|_| DENIED);
        }
        if channel.protocol == "telegram" {
            return telegram::admitted_binding(
                tx,
                channel,
                key,
                anchor.room_id(),
                anchor.sender_id(),
                anchor.bot_id(),
            )
            .await
            .map_err(|_| DENIED);
        }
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
        metadata[format!("{}_source", self.channel().protocol)] = json!(self.source);
        metadata[format!("{}_delivery", self.channel().protocol)] = json!(id);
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
        crate::core::websocket::notify(tx, "goal.referrer", None, Value::Null).await.map_err(storage)?;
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
            WHERE i.id=$1 AND i.metadata->(m.platform||'_answer')=to_jsonb(m.id) AND m.id=$2
              AND m.direction='inbound' AND m.status='received' AND m.user_id=i.user_id
              AND p.connection_id=i.connection_id AND p.service_id=i.service_id AND p.user_id=i.user_id
              AND p.platform=m.platform AND p.direction='outbound' AND p.status IN ('sent','delivered','read') AND p.deleted_at IS NULL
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
    let Some((id, linked))=sqlx::query_as::<_,(Uuid,bool)>(
        "SELECT i.id,coalesce(p.metadata->'native_goal_question'=to_jsonb(i.id),false) FROM public.messenger_messages m
         JOIN public.messenger_messages p ON p.remote_message_id=m.reply_to AND p.connection_id=m.connection_id
           AND p.service_id=m.service_id AND p.messenger_room_id=m.messenger_room_id AND p.user_id=m.user_id
           AND p.direction='outbound' AND p.platform=m.platform AND p.status IN ('sent','delivered','read') AND p.deleted_at IS NULL
         JOIN public.messenger_interactions i ON i.connection_id=p.connection_id AND i.agent_id=$2
           AND i.user_id=p.user_id AND i.room_id=p.messenger_room_id::text AND i.service_id=p.service_id
           AND i.kind='goal_referrer_question' AND i.metadata ? (m.platform||'_source')
           AND (p.metadata->'native_goal_question'=to_jsonb(i.id)
             OR p.metadata#>'{rust_external_delivery/v1,delivery_id}'=i.metadata->(m.platform||'_delivery'))
         WHERE m.id=$1 AND m.direction='inbound' FOR NO KEY UPDATE OF i")
        .bind(input.id()).bind(channel.agent_id).fetch_optional(&mut **tx).await? else {return Ok(false)};
    if input.status() != InputStatus::Received {
        return Ok(true);
    }
    // The polling queue must leave even late replies to the Goal worker.
    if matches!(channel.protocol, "telegram" | "nextcloud_talk" | "one_bot") {
        sqlx::query("UPDATE public.messenger_messages SET metadata=metadata||jsonb_build_object('native_goal_reply',$2::uuid)
            WHERE id=$1 AND NOT metadata ? 'native_goal_reply'")
            .bind(input.id()).bind(id).execute(&mut **tx).await?;
    }
    if !input.is_stale()
        && input.requester_user_id().is_some()
        && !input.text().trim().is_empty()
        && input.text().chars().count() <= 8000
        && crate::core::editorial::safe_text(input.text())
        && !messenger::external_ingress::push::has_media(tx, channel, input.id()).await?
    {
        // A reply to a linked prompt supersedes a queued reminder, including
        // its retry delay. A newly sent prompt still needs its delivery link.
        sqlx::query("UPDATE public.messenger_interactions i SET metadata=
             (CASE WHEN $5 AND i.prompt_message_id IS NOT NULL
                   THEN i.metadata-($6::text||'_delivery')-($6::text||'_retry_at')
                   ELSE i.metadata END)||jsonb_build_object($4::text,$2::uuid)
             FROM public.work w WHERE i.id=$1 AND i.status='PENDING' AND NOT i.metadata ? $4::text
               AND i.metadata->'work_id'=to_jsonb(w.id) AND w.requester_user_id=$3 AND w.deleted_at IS NULL")
            .bind(id).bind(input.id()).bind(input.requester_user_id())
            .bind(format!("{}_answer", channel.protocol)).bind(linked).bind(channel.protocol).execute(&mut **tx).await?;
    }
    crate::core::websocket::notify(tx, "goal.referrer", None, Value::Null).await?;
    Ok(true)
}

pub(crate) async fn serve(state: AppState) {
    tokio::join!(Queue::Talk.run(&state), Queue::Delivery.run(&state));
}

#[derive(Clone, Copy, Debug)]
enum Queue {
    Talk,
    Delivery,
}

impl Queue {
    /// Each worker owns a clock so a slow remote read cannot hold up an
    /// answer. Idle discovery needs no transaction, prompt or credentials.
    async fn run(self, state: &AppState) {
        use chrono::{DateTime, Utc};
        let (period, timeout, deadline) = match self {
            Self::Talk => (2, 75, concat!(
                "SELECT now(),min(coalesce((i.metadata->>'talk_poll_at')::timestamptz,now())) ",
                include_str!("external/talk.sql"),
            )),
            Self::Delivery => (1, 110, concat!(
                "SELECT now(),min(coalesce((i.metadata->>(c.message_platform||'_retry_at'))::timestamptz,now())) ",
                include_str!("external/deliveries.sql"),
            )),
        };
        let period = Duration::from_secs(period);
        let mut clock = crate::app::signals::GOAL_REFERRER.clock(period);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => return,
                _ = clock.tick() => {}
            }
            let next = tokio::select! {
                _ = state.shutdown.cancelled() => return,
                result = sqlx::query_as::<_, (DateTime<Utc>, Option<DateTime<Utc>>)>(deadline)
                    .fetch_one(&state.pool) => result,
            };
            match next {
                Ok((_, None)) => continue,
                Ok((now, Some(at))) if at > now => {
                    clock.after((at - now).to_std().unwrap_or(period).max(period));
                    continue;
                }
                Ok(_) => {}
                Err(error) => {
                    clock.deadline(Err(error));
                    continue;
                }
            }
            loop {
                // A competing worker can win the claim after discovery.
                let claim = async {
                    match self {
                        Self::Talk => polling::poll(state).await,
                        Self::Delivery => one(state).await,
                    }
                };
                tokio::select! {
                    _ = state.shutdown.cancelled() => return,
                    result = tokio::time::timeout(Duration::from_secs(timeout), claim) => match result {
                        Ok(Ok(true)) => continue,
                        Ok(Ok(false)) => break,
                        _ => {
                            tracing::warn!(queue = ?self, "External Goal interaction awaits reconciliation");
                            break;
                        }
                    }
                }
            }
            clock.retry();
        }
    }
}

async fn one(state: &AppState) -> Result<bool, InferenceError> {
    let key = state.encryption.as_deref().ok_or(DENIED)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let candidate = sqlx::query_as::<_, (Uuid, Uuid, i32, String, String, Option<Uuid>, Option<Uuid>, String)>(concat!(
        "SELECT i.id,w.id,i.agent_id,i.title,i.body,(i.metadata->>(c.message_platform||'_delivery'))::uuid,
            (i.metadata->>(c.message_platform||'_answer'))::uuid,c.message_platform ",
        include_str!("external/deliveries.sql"),
        " AND (i.metadata->>(c.message_platform||'_retry_at') IS NULL
               OR (i.metadata->>(c.message_platform||'_retry_at'))::timestamptz<=clock_timestamp())
          ORDER BY i.created_at,i.id LIMIT 1 FOR NO KEY UPDATE OF i SKIP LOCKED",
    ))
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?;
    let Some((id, work, agent, title, body, delivery, answer, platform)) = candidate else {
        return Ok(false);
    };
    if super::super::super::windows::paused(&mut tx)
        .await
        .map_err(storage)?
    {
        return Ok(false);
    }
    // Back off before revalidation so one revoked account cannot starve others.
    sqlx::query("UPDATE messenger_interactions SET metadata=metadata||jsonb_build_object($2::text,clock_timestamp()+interval '2 minutes') WHERE id=$1")
        .bind(id).bind(format!("{platform}_retry_at")).execute(&mut *tx).await.map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    if let Some(message) = answer
        && delivery.is_none()
    {
        Box::pin(wait::external_answer(
            &state.pool,
            &mut tx,
            key,
            id,
            message,
        ))
        .await
        .map_err(|_| DENIED)?;
        tx.commit().await.map_err(storage)?;
        return Ok(true);
    }
    let delivery = delivery.ok_or(DENIED)?;
    let q = Question::lock(&mut tx, work, agent, false, 2).await?;
    let Destination::External(route) = &q.recipient else {
        return Err(DENIED);
    };
    let valid=sqlx::query_scalar::<_,bool>("SELECT true FROM messenger_interactions
        WHERE id=$1 AND status='PENDING' AND metadata->'native_referrer'=$2 AND metadata->($7::text)=to_jsonb($3::uuid)
          AND room_id=$4 AND body=$5 AND title=$6 FOR SHARE")
        .bind(id).bind(json!(q.signature())).bind(delivery).bind(route.room.to_string()).bind(&body).bind(&title).bind(format!("{platform}_delivery"))
        .fetch_optional(&mut *tx).await.map_err(storage)?;
    if q.scope.platform != platform || !q.scope.active || valid != Some(true) {
        return Err(DENIED);
    }
    let proof = route.binding(&mut tx, key).await?;
    tx.commit().await.map_err(storage)?;
    let text = format!(
        "{title} · #{}\n{body}",
        id.simple().to_string()[..12].to_ascii_uppercase()
    );
    let sent = if platform == "one_bot" {
        one_bot::reply(state, route.channel(), route.source, delivery, &text, proof)
            .await
            .map_err(|_| DENIED)?
    } else if platform == "nextcloud_talk" {
        talk::reply(state, route.channel(), route.source, delivery, &text, proof)
            .await
            .map_err(|_| DENIED)?
    } else if platform == "whatsapp" {
        whatsapp::reply_to_admitted(state, route.channel(), route.source, delivery, &text, proof)
            .await
            .map_err(|_| DENIED)?
    } else if platform == "telegram" {
        telegram::reply_to_admitted(
            state,
            route.channel(),
            route.source,
            delivery,
            &text,
            Some(proof),
        )
        .await
        .map_err(|_| DENIED)?
    } else {
        matrix::reply_to_admitted(state, route.channel(), route.source, delivery, &text, proof)
            .await
            .map_err(|_| DENIED)?
    };
    let message = sent.first().ok_or(DENIED)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    if platform == "one_bot" {
        // Serialize receipt linking with private events arriving on the same socket.
        resolve_referrer(&mut tx, route.channel(), route.source)
            .await
            .map_err(|_| DENIED)?;
    }
    let linked=sqlx::query("WITH prompt AS (
        UPDATE messenger_messages SET metadata=metadata||jsonb_build_object('native_goal_question',$1::uuid)
        WHERE id=ANY($2) AND status IN ('sent','delivered','read') AND messenger_room_id=$3 AND metadata#>'{rust_external_delivery/v1,delivery_id}'=to_jsonb($4::uuid)
        RETURNING id)
        UPDATE messenger_interactions SET metadata=metadata-($5::text)-($6::text),
          prompt_message_id=coalesce(prompt_message_id,prompt.id::text)
        FROM prompt WHERE prompt.id=$7 AND (SELECT count(*) FROM prompt)=cardinality($2)
          AND messenger_interactions.id=$1 AND metadata->($5::text)=to_jsonb($4::uuid)
          AND status='PENDING'")
        .bind(id).bind(&sent).bind(route.room).bind(delivery)
        .bind(format!("{platform}_delivery")).bind(format!("{platform}_retry_at")).bind(message)
        .execute(&mut *tx).await.map_err(storage)?;
    if linked.rows_affected() != 1 {
        return Err(DENIED);
    }
    // The prompt is now eligible for replies, and its reminder deadline
    // becomes visible to the Goal scheduler after this commit.
    crate::core::websocket::notify(&mut tx, "goal.referrer", None, Value::Null)
        .await
        .map_err(storage)?;
    if platform == "one_bot" {
        let early = sqlx::query_scalar::<_, Uuid>(
            "SELECT m.id FROM messenger_messages m
            JOIN messenger_messages p ON p.id=ANY($1) AND p.remote_message_id=m.reply_to
              AND p.connection_id=m.connection_id AND p.messenger_room_id=m.messenger_room_id
              AND p.service_id=m.service_id AND m.user_id=p.user_id AND m.platform=p.platform
            WHERE m.direction='inbound' AND m.status='received' AND m.deleted_at IS NULL
              AND m.requester_user_id=$2 AND m.metadata ? 'rust_external_observation'
            ORDER BY m.created_at,m.id LIMIT 16",
        )
        .bind(&sent)
        .bind(route.user)
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?;
        for source in early {
            let input = input::lock_input(&mut tx, route.channel(), source)
                .await
                .map_err(|_| DENIED)?;
            capture(&mut tx, route.channel(), &input)
                .await
                .map_err(storage)?;
        }
    }
    tx.commit().await.map_err(storage)?;
    Ok(true)
}
