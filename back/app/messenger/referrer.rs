//! Direct external questions use the same authenticated inbox and delivery journal
//! as conversations. Persist the destination before any provider I/O.
use crate::app::inference::contracts::InferenceError;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;
use crate::{
    app::messenger::{
        external_delivery::resolve_referrer,
        external_reply,
        external_ingress::{
            Scope as Channel,
            input::{self, ExternalInput, InputStatus},
        },
    },
    core::{http::AppState, crypto::Encryption},
};
use std::time::Duration;
#[cfg(room_polling)]
use external_reply::POLLING;
#[cfg(room_polling)]
mod polling;

#[derive(serde::Serialize, sqlx::FromRow)]
pub(crate) struct Route {
    pub(crate) room: Uuid,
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
    #[serde(rename = "talk_base")] // Preserve the signed route format on existing waits.
    provider_base: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    one_bot_platform: Option<String>,
}

mod work_question;
mod implicit;
pub(crate) use implicit::authorize_implicit;
impl Route {
    fn channel(&self) -> Channel {
        Channel {
            connection_id: self.connection,
            service_id: self.service,
            agent_id: self.agent,
            protocol: if self.one_bot_platform.is_some() {
                "one_bot"
            } else if let (Some(_), Some(protocol)) = (&self.provider_base, crate::modules::ROOM_PROTOCOL) {
                protocol
            } else if self.whatsapp_number.is_some() {
                "whatsapp"
            } else if self.telegram_bot.is_some() {
                "telegram"
            } else {
                "matrix"
            },
        }
    }

    pub(crate) async fn lock(
        tx: &mut Tx<'_>,
        agent: i32,
        work: Uuid,
        s: Recipient<'_>,
    ) -> Result<Self, InferenceError> {
        Self::lock_source(tx,agent,work,s,None).await
    }

    async fn lock_source(tx:&mut Tx<'_>,agent:i32,work:Uuid,s:Recipient<'_>,source:Option<Uuid>)->Result<Self,InferenceError>{
        if !crate::app::agent::dialogue::lock_human_dialogue(tx, agent, s.user)
            .await
            .map_err(storage)?
        {
            return Err(DENIED);
        }
        let route = sqlx::query_as::<_,Self>(
            include_str!(concat!(env!("OUT_DIR"), "/route.sql")))
            .bind(agent).bind(s.account).bind(s.peer).bind(work).bind(s.user).bind(s.platform)
            .bind(match s.platform {
                "matrix" => "matrix_account",
                "telegram" => "telegram_bot",
                "whatsapp" | "one_bot" => "recipient_id",
                value if Some(value) == crate::modules::ROOM_PROTOCOL => "recipient_id",
                _ => return Err(DENIED),
            })
            .bind(crate::modules::ROOM_PROTOCOL).bind(source)
            .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        resolve_referrer(tx, route.channel(), route.source)
            .await
            .map_err(|_| DENIED)?;
        Ok(route)
    }

    async fn binding(&self, tx: &mut Tx<'_>, key: &Encryption) -> Result<[u8; 32], InferenceError> {
        external_reply::referrer_binding(
            tx, self.channel(), key, self.source,
            self.one_bot_platform.as_deref(), self.provider_base.as_deref(),
        ).await
    }

    pub(crate) async fn stage(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        title: &str,
        body: &str,
        metadata: Value,
    ) -> Result<Uuid, InferenceError> {
        self.stage_prompt(tx,id,title,body,metadata,"goal_referrer_question",json!([])).await
    }

    async fn stage_prompt(&self,tx:&mut Tx<'_>,id:Uuid,title:&str,body:&str,mut metadata:Value,kind:&str,options:Value,
    ) -> Result<Uuid, InferenceError> {
        metadata[format!("{}_source", self.channel().protocol)] = json!(self.source);
        metadata[format!("{}_delivery", self.channel().protocol)] = json!(id);
        let inserted=sqlx::query(
            "INSERT INTO public.messenger_interactions(id,reference,kind,agent_id,connection_id,service_id,room_id,user_id,
               title,body,options,free_text,metadata,expires_at)
             SELECT $1,$2,$8,$3,connection_id,service_id,messenger_room_id::text,user_id,
               $4,$5,$9,true,$6,NULL
             FROM public.messenger_messages WHERE id=$7")
            .bind(id).bind(id.simple().to_string()[..12].to_ascii_uppercase()).bind(self.agent)
            .bind(title).bind(body).bind(metadata).bind(self.source).bind(kind).bind(options)
            .execute(&mut **tx).await.map_err(storage)?;
        if inserted.rows_affected() != 1 {
            return Err(DENIED);
        }
        crate::core::websocket::notify(tx, "goal.referrer", None, Value::Null).await.map_err(storage)?;
        Ok(self.room)
    }

    pub(crate) async fn answer(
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
              AND p.messenger_room_id=m.messenger_room_id AND (p.remote_message_id=m.reply_to OR
                (m.reply_to IS NULL AND m.metadata->'native_goal_reply'=to_jsonb(i.id) AND p.id::text=i.prompt_message_id))
              AND p.metadata->'native_goal_question'=to_jsonb(i.id)
            RETURNING m.text")
            .bind(id).bind(message).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)
    }
}

/// Prefer explicit replies. Replayed events and late replies to a closed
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
           AND i.kind IN ('goal_referrer_question','question') AND i.metadata ? (m.platform||'_source')
           AND (p.metadata->'native_goal_question'=to_jsonb(i.id)
             OR p.metadata#>'{rust_external_delivery/v1,delivery_id}'=i.metadata->(m.platform||'_delivery'))
         WHERE m.id=$1 AND m.direction='inbound' FOR NO KEY UPDATE OF i")
        .bind(input.id()).bind(channel.agent_id).fetch_optional(&mut **tx).await? else {return implicit::enqueue(tx,channel,input).await};
    if input.status() != InputStatus::Received {
        return Ok(true);
    }
    // The polling queue must leave even late replies to the Goal worker.
    if matches!(channel.protocol, "telegram" | "one_bot") || Some(channel.protocol) == crate::modules::ROOM_PROTOCOL {
        sqlx::query("UPDATE public.messenger_messages SET metadata=metadata||jsonb_build_object('native_goal_reply',$2::uuid)
            WHERE id=$1 AND NOT metadata ? 'native_goal_reply'")
            .bind(input.id()).bind(id).execute(&mut **tx).await?;
    }
    if input.requester_user_id().is_some()
        && (!input.text().trim().is_empty() || input.has_attachments())
    {
        // A reply to a linked prompt supersedes a queued reminder, including
        // its retry delay. A newly sent prompt still needs its delivery link.
        sqlx::query("UPDATE public.messenger_interactions i SET metadata=
             (CASE WHEN $5 AND i.prompt_message_id IS NOT NULL
                   THEN i.metadata-($6::text||'_delivery')-($6::text||'_retry_at')
                   ELSE i.metadata END)||jsonb_build_object($4::text,$2::uuid)
             FROM public.work w WHERE i.id=$1 AND i.status='PENDING' AND NOT i.metadata ? $4::text
               AND (i.kind='question' OR $7)
               AND i.metadata->'work_id'=to_jsonb(w.id) AND w.requester_user_id=$3 AND w.deleted_at IS NULL")
            .bind(id).bind(input.id()).bind(input.requester_user_id())
            .bind(format!("{}_answer", channel.protocol)).bind(linked).bind(channel.protocol).bind(!input.text().trim().is_empty()).execute(&mut **tx).await?;
    }
    crate::core::websocket::notify(tx, "goal.referrer", None, Value::Null).await?;
    Ok(true)
}

pub(crate) async fn serve<H: Handler>(state: AppState) {
    #[cfg(not(room_polling))]
    tokio::join!(implicit::serve(&state),Queue::Delivery.run::<H>(&state));
    #[cfg(room_polling)]
    tokio::join!(implicit::serve(&state),Queue::Poll.run::<H>(&state), Queue::Delivery.run::<H>(&state));
}

#[derive(Clone, Copy, Debug)]
enum Queue {
    #[cfg(room_polling)]
    Poll,
    Delivery,
}

impl Queue {
    /// Each worker owns a clock so a slow remote read cannot hold up an
    /// answer. Idle discovery needs no transaction, prompt or credentials.
    async fn run<H: Handler>(self, state: &AppState) {
        use chrono::{DateTime, Utc};
        let (period, deadline) = match self {
            #[cfg(room_polling)]
            Self::Poll => (2, concat!(
                "SELECT now(),min(coalesce((i.metadata->>($2::text))::timestamptz,now())) ",
                include_str!("referrer/polling.sql"),
            )),
            Self::Delivery => (1, concat!(
                "SELECT now(),min(coalesce((i.metadata->>(c.message_platform||'_retry_at'))::timestamptz,now())) ",
                include_str!("referrer/deliveries.sql"),
            )),
        };
        let period = Duration::from_secs(period);
        let mut clock = crate::app::signals::GOAL_REFERRER.clock(period);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => return,
                _ = clock.tick() => {}
            }
            let discovery = match self {
                #[cfg(room_polling)]
                Self::Poll => sqlx::query_as::<_, (DateTime<Utc>, Option<DateTime<Utc>>)>(deadline)
                    .bind(POLLING.protocol).bind(POLLING.deadline),
                Self::Delivery => sqlx::query_as::<_, (DateTime<Utc>, Option<DateTime<Utc>>)>(deadline).bind(PROTOCOLS),
            };
            let next = tokio::select! {
                _ = state.shutdown.cancelled() => return,
                result = discovery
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
                        #[cfg(room_polling)]
                        Self::Poll => polling::poll::<H>(state).await,
                        Self::Delivery => one::<H>(state).await,
                    }
                };
                tokio::select! {
                    _ = state.shutdown.cancelled() => return,
                    result = claim => match result {
                        Ok(true) => continue,
                        Ok(false) => break,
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

async fn one<H: Handler>(state: &AppState) -> Result<bool, InferenceError> {
    let key = state.encryption.as_deref().ok_or(DENIED)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let candidate = sqlx::query_as::<_, (Uuid, Uuid, i32, String, String, Option<Uuid>, Option<Uuid>, String, bool)>(concat!(
        "SELECT i.id,w.id,i.agent_id,i.title,i.body,(i.metadata->>(c.message_platform||'_delivery'))::uuid,
            (i.metadata->>(c.message_platform||'_answer'))::uuid,c.message_platform,i.kind='question' ",
        include_str!("referrer/deliveries.sql"),
        " AND (i.metadata->>(c.message_platform||'_retry_at') IS NULL
               OR (i.metadata->>(c.message_platform||'_retry_at'))::timestamptz<=clock_timestamp())
          ORDER BY i.created_at,i.id LIMIT 1 FOR NO KEY UPDATE OF i SKIP LOCKED",
    ))
    .bind(PROTOCOLS)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?;
    let Some((id, work, agent, title, body, delivery, answer, platform, generic)) = candidate else {
        return Ok(false);
    };
    if !generic && H::paused(&mut tx)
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
        if generic {
            work_question::answer(&mut tx,key,id,work,agent,message).await?;
        } else {
        Box::pin(H::answer(
            &state.pool,
            &mut tx,
            key,
            id,
            message,
        ))
        .await
        .map_err(|_| DENIED)?;
        }
        tx.commit().await.map_err(storage)?;
        return Ok(true);
    }
    let delivery = delivery.ok_or(DENIED)?;
    let q = work_question::pending::<H>(&mut tx, work, agent,generic).await?;
    let route = &q.route;
    let valid=sqlx::query_scalar::<_,bool>("SELECT true FROM messenger_interactions
        WHERE id=$1 AND status='PENDING' AND metadata->'native_referrer'=$2 AND metadata->($7::text)=to_jsonb($3::uuid)
          AND room_id=$4 AND body=$5 AND title=$6 FOR SHARE")
        .bind(id).bind(json!(q.signature)).bind(delivery).bind(route.room.to_string()).bind(&body).bind(&title).bind(format!("{platform}_delivery"))
        .fetch_optional(&mut *tx).await.map_err(storage)?;
    if q.platform != platform || !q.active || valid != Some(true) {
        return Err(DENIED);
    }
    let proof = route.binding(&mut tx, key).await?;
    tx.commit().await.map_err(storage)?;
    let text = format!(
        "{title} · #{}\n{body}",
        id.simple().to_string()[..12].to_ascii_uppercase()
    );
    let sent = external_reply::send(
        state, route.channel(), route.source, delivery, &text, proof, external_reply::Target::Referrer,
    ).await.ok_or(DENIED)?;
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
            ORDER BY m.created_at,m.id",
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

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) const PROTOCOLS: &[&str] = &["matrix", "telegram", "whatsapp", #[cfg(room_polling)] POLLING.protocol, "one_bot"];

pub(crate) fn pending_keys() -> Vec<String> {
    PROTOCOLS.iter().flat_map(|protocol| [
        format!("{protocol}_delivery"), format!("{protocol}_answer")
    ]).collect()
}

pub(crate) struct Recipient<'a> {
    pub account: i32,
    pub peer: &'a str,
    pub platform: &'a str,
    pub user: i32,
}

pub(crate) struct Pending {
    pub route: Route,
    pub signature: [u8; 32],
    pub platform: String,
    pub active: bool,
}

// The caller revalidates the live work under its own locks before and after I/O.
pub(crate) trait Handler {
    async fn paused(tx: &mut Tx<'_>) -> Result<bool, sqlx::Error>;
    async fn lock(tx: &mut Tx<'_>, work: Uuid, agent: i32) -> Result<Pending, InferenceError>;
    async fn answer(
        pool: &PgPool, tx: &mut Tx<'_>, key: &Encryption, id: Uuid, message: Uuid,
    ) -> Result<(), InferenceError>;
}
