//! Native Chat delivery is a journal insert. Commit the receipt, the next
//! deadline and live notification together, including after worker restarts.
use super::Tx;
use crate::app::{agent::dialogue::lock_human_dialogue_for_role, messenger::native_input};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(test)]
#[path = "../tests/process_choices/reminders/mod.rs"]
pub(crate) mod tests;

pub(in crate::app::messenger) fn schedule(metadata: &mut Value, first: i64, second: i64) {
    metadata["_reminder_due"] = json!(Utc::now() + TimeDelta::hours(first));
    metadata["_reminder_delays"] = json!([second * 3600]);
}

type ReminderRole = for<'a, 'pool> fn(
    &'a mut Tx<'pool>, Uuid, i32,
) -> futures_util::future::BoxFuture<'a, Result<Option<Option<i32>>, sqlx::Error>>;

pub(crate) static PLANNER_ROLE: std::sync::OnceLock<ReminderRole> = std::sync::OnceLock::new();

const RETRY: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(300);

pub(crate) async fn serve_reminders(pool: PgPool, shutdown: CancellationToken) {
    let mut due = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep_until(due) => {}
        }
        let started = tokio::time::Instant::now();
        let wait = tokio::select! {
            _ = shutdown.cancelled() => return,
            outcome = batch(&pool, None) => outcome.unwrap_or_else(|_| {
                tracing::warn!("Unable to read native choice reminders");
                RETRY
            }),
        };
        // New reminders are scheduled at least four hours out. The same
        // bounded scan finds the next deadline, with a five-minute safety
        // scan for older writers and the original cadence while offline.
        due = started + if crate::app::signals::online() { wait } else { wait.min(RETRY) };
    }
}

#[derive(sqlx::FromRow)]
struct Candidate {
    id: Uuid,
    room: Uuid,
    user_id: i32,
    due: String,
    wait: i32,
}

async fn batch(pool: &PgPool, only: Option<Uuid>) -> Result<Duration, sqlx::Error> {
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT i.id, m.messenger_room_id AS room, u.galaris_user_id AS user_id,
          i.metadata->>'_reminder_due' AS due,
          CASE WHEN slot.next_due>statement_timestamp()
               THEN ceil(extract(epoch FROM slot.next_due-statement_timestamp()))::integer
               ELSE 0 END AS wait
         FROM public.messenger_interactions i
         JOIN public.services s ON s.id=i.service_id AND s.code='chat'
         JOIN public.messenger_messages m ON m.id=CASE WHEN pg_input_is_valid(i.prompt_message_id,'uuid')
           THEN i.prompt_message_id::uuid END AND m.messenger_room_id::text=i.room_id
         JOIN public.messenger_users u ON u.id=m.messenger_user_id AND u.galaris_user_id IS NOT NULL
         CROSS JOIN LATERAL (
             SELECT CASE WHEN pg_input_is_valid(i.metadata->>'_reminder_due','timestamp with time zone')
                         THEN (i.metadata->>'_reminder_due')::timestamptz END AS next_due
         ) slot
         WHERE ($1::uuid IS NULL OR i.id=$1) AND i.status='PENDING' AND i.free_text
           AND i.user_id='user:'||u.galaris_user_id::text AND i.agent_id IS NOT NULL
           AND i.connection_id=m.connection_id AND i.service_id=m.service_id
           AND i.metadata ? '_reminder_due' AND (i.expires_at IS NULL OR i.expires_at>statement_timestamp())
           AND ((i.kind='process_human_activity' AND m.metadata->'native_process_question'=to_jsonb(i.id))
             OR (i.kind='planner_clarification' AND m.metadata->'native_clarification'=to_jsonb(i.id)))
           AND slot.next_due<=statement_timestamp()+make_interval(secs=>$2)
         ORDER BY slot.next_due,i.id LIMIT 5",
    ).bind(only).bind(IDLE.as_secs_f64()).fetch_all(pool).await?;
    let mut next = IDLE;
    for row in rows {
        if row.wait > 0 {
            return Ok(next.min(Duration::from_secs(row.wait as u64)));
        }
        next = RETRY;
        if deliver(pool, row).await.is_err() {
            tracing::warn!("Native choice reminder interrupted");
        }
    }
    Ok(next)
}

#[derive(sqlx::FromRow)]
struct Question {
    id: Uuid,
    agent_id: i32,
    connection_id: i32,
    service_id: i32,
    planner: bool,
    room_id: String,
    metadata: Value,
    title: String,
    body: String,
    reference: String,
    language: String,
    delays: Option<Value>,
    expires_at: Option<DateTime<Utc>>,
}

async fn deliver(pool: &PgPool, row: Candidate) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    if !crate::app::messenger::native_reply::try_notification_room(&mut tx, row.room).await? {
        // Contention is not revocation. Keep this reminder's due slot intact.
        return Ok(());
    }
    // Chat admissions lock the room first. Re-read the exact due slot under
    // lock so a concurrent answer or another delivery wins cleanly.
    let target = native_input::lock_target(&mut tx, row.room, row.user_id)
        .await
        .map_err(|_| sqlx::Error::Protocol("Chat target unavailable".into()))?;
    let Some(question) = sqlx::query_as::<_,Question>(
        "SELECT i.id,i.agent_id,i.connection_id,i.service_id,i.room_id,i.metadata,i.kind='planner_clarification' AS planner,
          i.title,i.body,i.reference,coalesce(i.metadata->>'language',u.language,'en') AS language,
          i.metadata->'_reminder_delays' AS delays,i.expires_at
         FROM public.messenger_interactions i JOIN public.users u ON u.id=$3
         WHERE i.id=$1 AND i.room_id=$2::uuid::text AND i.user_id='user:'||u.id::text
           AND i.metadata->>'_reminder_due'=$4 AND i.status='PENDING' AND i.free_text
           AND i.kind IN ('planner_clarification','process_human_activity')
           AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
         FOR UPDATE OF i SKIP LOCKED",
    ).bind(row.id).bind(row.room).bind(row.user_id).bind(&row.due)
        .fetch_optional(&mut *tx).await? else { return Ok(()) };
    if let Some(target) = target
        && question.allowed(&mut tx, &target).await?
    {
        question.publish(&mut tx, &target, &row.due).await?;
    }

    // Revocation also consumes this slot. Never replay a missed reminder
    // immediately upon restoring access.
    let mut next = json!({});
    if let Some(delays) = question.delays.as_ref().and_then(Value::as_array)
        && let Some(seconds) = delays.first().and_then(Value::as_i64).filter(|s| *s > 0)
        && let Some(due) =
            TimeDelta::try_seconds(seconds).and_then(|d| Utc::now().checked_add_signed(d))
        && question.expires_at.is_none_or(|expires| due < expires)
    {
        next = json!({"_reminder_due":due,"_reminder_delays":&delays[1..]});
    }
    sqlx::query("UPDATE public.messenger_interactions SET metadata=(metadata-'_reminder_due'-'_reminder_delays')||$2::jsonb WHERE id=$1")
        .bind(row.id).bind(next).execute(&mut *tx).await?;
    tx.commit().await
}

impl Question {
    async fn allowed(
        &self,
        tx: &mut Tx<'_>,
        target: &native_input::Target,
    ) -> Result<bool, sqlx::Error> {
        if target.agent_id != self.agent_id
            || target.service_id != self.service_id
            || target.connection_id != self.connection_id
            || !native_input::channel_enabled(tx).await?
            || !native_input::target_enabled(tx, target).await?
        {
            return Ok(false);
        }
        let user = target.requester;
        let role = if self.planner {
            let resolve = PLANNER_ROLE.get().ok_or_else(|| {
                sqlx::Error::Protocol("Missing planner reminder authorization".into())
            })?;
            let Some(role) = resolve(tx, self.id, user).await?
            else {
                return Ok(false);
            };
            role
        } else {
            if self.metadata["assigned_user_id"] != user || self.metadata["question_id"] != json!(self.id) {
                return Ok(false);
            }
            let Some(attempt) = self.metadata["attempt_id"].as_str().and_then(|id| id.parse().ok()) else {
                return Ok(false);
            };
            if !crate::app::process::mcp::pending::reminder_active(
                tx, self.id, self.agent_id, user, attempt, &self.metadata["run_id"], &self.body, &self.room_id,
            )
                .await?
            {
                return Ok(false);
            }
            None
        };
        Ok(
            crate::core::authorize::lock_any(tx, user, role, &["CHAT_SEND"]).await?
                && lock_human_dialogue_for_role(tx, self.agent_id, user, role).await?,
        )
    }

    async fn publish(
        &self,
        tx: &mut Tx<'_>,
        target: &native_input::Target,
        slot: &str,
    ) -> Result<(), sqlx::Error> {
        let (heading, label) = match self.language.as_str() {
            "fr" => ("Rappel — ", "Référence : "),
            "zh" => ("提醒：", "参考编号："),
            _ => ("Reminder — ", "Reference: "),
        };
        let text = format!(
            "**{heading}{}**\n\n{}\n\n{label}#{}",
            self.title,
            self.body.trim(),
            self.reference
        );
        let message = sqlx::query_scalar::<_,Uuid>(
            "INSERT INTO public.messenger_messages(id,connection_id,service_id,platform,remote_message_id,
                direction,messenger_room_id,messenger_user_id,sender_messenger_user_id,room_id,user_id,
                text,reply_to,status,metadata,topic_id,topic_overridden,contact_memory_item_id)
             SELECT gen_random_uuid(),p.connection_id,p.service_id,'internal',$5,'outbound',p.messenger_room_id,
                p.messenger_user_id,p.sender_messenger_user_id,p.room_id,p.user_id,$6,p.remote_message_id,'accepted',
                (p.metadata-'native_process_question')||jsonb_build_object('interaction_reminder_prompt',p.id),
                p.topic_id,p.topic_overridden,p.contact_memory_item_id
             FROM public.messenger_interactions i JOIN public.messenger_messages p
               ON p.id=CASE WHEN pg_input_is_valid(i.prompt_message_id,'uuid') THEN i.prompt_message_id::uuid END
             WHERE i.id=$1 AND p.connection_id=i.connection_id AND p.service_id=i.service_id AND p.user_id=i.user_id
               AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp())
               AND p.messenger_room_id=$2 AND p.messenger_user_id=$3 AND p.sender_messenger_user_id=$4
               AND p.status='accepted' AND p.direction='outbound' AND p.platform='internal' AND p.deleted_at IS NULL
               AND p.metadata->($7::text)=to_jsonb(i.id)
             ON CONFLICT(connection_id,remote_message_id,direction) DO NOTHING RETURNING id",
        ).bind(self.id).bind(target.room_id).bind(target.sender_id).bind(target.agent_identity)
        .bind(format!("choice-reminder:{}:{slot}",self.id)).bind(text)
        .bind(if self.planner{"native_clarification"}else{"native_process_question"})
        .fetch_optional(&mut **tx).await?;
        if let Some(message) = message {
            sqlx::query(
                "UPDATE public.messenger_rooms SET updated_at=clock_timestamp() WHERE id=$1",
            )
            .bind(target.room_id)
            .execute(&mut **tx)
            .await?;
            crate::app::messenger::notify_message(tx, target.room_id, message, true).await?;
        }
        Ok(())
    }
}
