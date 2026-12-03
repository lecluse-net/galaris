//! Own the committed queue, lease and recovery transitions for Conversation and Deep.

use std::io::{BufRead, Write};

use galaris_database::{
    Connection, Error, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_messenger::contact_access::{ContactCatalog, InboundVerdict};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::checkpoint_codec::CheckpointReader;
use crate::scheduler_recovery::{self, RoundVerdict};

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) const RECOVERY_ROUND: &str = "
    SELECT id::text, room_id::text AS room, driver_code, effect_started, control_action,
           delivery_state, voice_session_id IS NOT NULL AND coalesce(lease_owner, '') LIKE 'voice:%' AS voice,
           voice_session_id IS NOT NULL AND driver_code = 'rust_task_pilot' AS native_voice,
           encrypted_checkpoint IS NOT NULL AS has_checkpoint,
           coalesce(encrypted_checkpoint <> '', false) AS inspect_checkpoint,
           contact_permission_key IS NOT NULL AS contact
    FROM public.conversation_rounds
    WHERE status IN ('CLAIMED', 'RUNNING')";
const NEXT_ROUND: &str = "
    SELECT r.id::text, r.room_id::text AS room, r.driver_code, r.effect_started, r.encrypted_checkpoint IS NOT NULL AS has_checkpoint,
           r.voice_session_id IS NOT NULL AND r.driver_code = 'rust_task_pilot' AS native_voice,
           r.contact_permission_key IS NOT NULL AS contact
    FROM public.conversation_rounds r
    WHERE r.status = 'FROZEN' AND NOT EXISTS (
        SELECT 1 FROM public.conversation_rounds active
        WHERE active.room_id = r.room_id AND active.status IN ('CLAIMED', 'RUNNING')
    ) AND NOT EXISTS (
        SELECT 1 FROM public.conversation_round_messages l
        JOIN public.messenger_messages m ON m.id=l.message_id
        WHERE l.round_id=r.id AND l.role='input' AND m.metadata ? 'standalone_conversation_text')
    ORDER BY r.created_at, r.id LIMIT 1 FOR NO KEY UPDATE OF r SKIP LOCKED";
const CLOSE_ATTEMPT: &str = "
    UPDATE public.conversation_round_attempts a
    SET status = $2, error = $3, finished_at = clock_timestamp()
    FROM public.conversation_rounds r
    WHERE r.id = $1::text::uuid AND a.round_id = r.id AND a.attempt_number = r.attempt_count";
const FINISH_ROUND: &str = "
    UPDATE public.conversation_rounds SET status = $2, last_error = $3,
           delivery_state = coalesce($4, delivery_state), control_action = CASE WHEN $5 THEN NULL ELSE control_action END,
           encrypted_checkpoint = CASE WHEN $6 THEN NULL ELSE encrypted_checkpoint END,
           finished_at = clock_timestamp(),
           interrupted_at = CASE WHEN $7 THEN clock_timestamp() ELSE interrupted_at END,
           lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL
    WHERE id = $1::text::uuid";
const CLAIM_ROUND: &str = "
    WITH owner AS (
        UPDATE public.conversation_rounds SET status = 'CLAIMED',
               driver_code = CASE WHEN voice_session_id IS NOT NULL AND driver_code = 'rust_task_pilot'
                                  THEN driver_code ELSE 'internal' END,
               attempt_count = attempt_count + 1, lease_owner = $2, lease_token = gen_random_uuid(),
               lease_expires_at = clock_timestamp() + make_interval(secs => $3::int)
        WHERE id = $1::text::uuid AND status = 'FROZEN'
        RETURNING id, attempt_count, lease_owner, lease_token
    )
    INSERT INTO public.conversation_round_attempts (id, round_id, attempt_number, worker_id, lease_token)
    SELECT gen_random_uuid(), id, attempt_count, lease_owner, lease_token FROM owner RETURNING lease_token::text";
const EXPIRED_DEEP: &str = "
    SELECT d.id::text, d.message_id::text AS message, s.id::text AS session, s.room_id::text AS room,
           s.agent_id, s.driver_code, d.state, d.stop_requested,
           d.encrypted_checkpoint IS NOT NULL AND d.encrypted_checkpoint <> '' AS has_checkpoint
    FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id = d.session_id
    WHERE d.state IN ('running', 'steering') AND d.lease_until <= clock_timestamp()
      AND (s.target->>'target_ref') IS DISTINCT FROM 'embedded:internal:standalone-deep/v1'
    ORDER BY d.lease_until, d.id LIMIT $1 FOR NO KEY UPDATE OF d SKIP LOCKED";
const DEEP_RECEIPT: &str = "
    SELECT reply.id::text FROM public.messenger_messages reply
    JOIN public.messenger_messages source ON source.id = $1::text::uuid
    WHERE reply.messenger_room_id = $2::text::uuid AND reply.connection_id = source.connection_id
      AND reply.platform = 'internal' AND reply.direction = 'outbound' AND reply.status = 'accepted'
      AND reply.reply_to = source.remote_message_id AND reply.metadata->>'deep_session' = $3
      AND reply.metadata->>'deep_submission' = $4
    ORDER BY reply.journal_position LIMIT 1";
const NEXT_DEEP: &str = "
    SELECT d.id::text, s.room_id::text AS room FROM public.deep_submissions d
    JOIN public.deep_sessions s ON s.id = d.session_id
    JOIN public.messenger_messages m ON m.id = d.message_id
    WHERE d.state = 'queued'
      AND (s.target->>'target_ref') IS DISTINCT FROM 'embedded:internal:standalone-deep/v1'
      AND NOT EXISTS (SELECT 1 FROM public.deep_submissions active
          WHERE active.session_id = s.id AND active.state IN ('running', 'steering', 'waiting_approval'))
    ORDER BY m.journal_position LIMIT 1 FOR NO KEY UPDATE OF d, s SKIP LOCKED";

#[derive(Deserialize)]
struct Startup {
    database: Settings,
    key: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Request {
    ClaimRound {
        worker: String,
        seconds: i32,
        contact_catalog: Option<ContactCatalog>,
    },
    ClaimDeep {
        seconds: i32,
        recovery_limit: i64,
        #[serde(default)]
        scoped_drivers: Vec<String>,
    },
    RenewRound {
        id: String,
        lease: String,
        seconds: i32,
    },
    RenewDeep {
        id: String,
        lease: String,
        seconds: i32,
    },
    InterruptRound {
        id: String,
        lease: String,
    },
    ReturnDeep {
        id: String,
        lease: String,
    },
}

struct Host<'a, R, W> {
    input: &'a mut R,
    output: &'a mut W,
    checkpoints: Option<&'a CheckpointReader>,
}

impl<R: BufRead, W: Write> Host<'_, R, W> {
    fn checkpoints(&self) -> Result<&CheckpointReader, Error> {
        self.checkpoints
            .ok_or_else(|| Error::Protocol("missing Conversation scheduler checkpoint key".into()))
    }

    fn fact(&mut self, kind: &str, id: &str) -> Result<Value, Error> {
        send(self.output, json!({"kind":kind,"id":id}))
            .map_err(|why| Error::Protocol(why.into()))?;
        let value = receive(self.input).map_err(|why| Error::Protocol(why.into()))?;
        if value["kind"] != "scheduler-fact" {
            return Err(Error::Protocol(
                "invalid Conversation scheduler fact".into(),
            ));
        }
        Ok(value)
    }

    fn flag(&mut self, kind: &str, id: &str) -> Result<bool, Error> {
        self.fact(kind, id)?["allowed"]
            .as_bool()
            .ok_or_else(|| Error::Protocol("invalid Conversation scheduler verdict".into()))
    }
}

async fn round_verdict(
    tx: &mut Tx<'_>,
    reader: &CheckpointReader,
    row: &PgRow,
) -> Result<RoundVerdict, Error> {
    let id: &str = row.try_get("id")?;
    let stored: Option<String> = if row.try_get("inspect_checkpoint")? {
        query_scalar(
            "SELECT encrypted_checkpoint FROM public.conversation_rounds WHERE id = $1::text::uuid",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await?
    } else {
        None
    };
    Ok(scheduler_recovery::round(
        reader,
        stored.as_deref(),
        row.try_get("driver_code")?,
        id,
        row.try_get("effect_started")?,
    ))
}

fn outcome(state: &str) -> Value {
    json!({"state":state})
}

pub(crate) async fn close_attempt(
    tx: &mut Tx<'_>,
    id: &str,
    status: &str,
    error: Option<&str>,
) -> Result<(), Error> {
    query(CLOSE_ATTEMPT)
        .bind(id)
        .bind(status)
        .bind(error)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn consume_inputs(tx: &mut Tx<'_>, id: &str) -> Result<(), Error> {
    query(
        "UPDATE public.conversation_round_messages l SET consumed_at = r.finished_at
           FROM public.conversation_rounds r WHERE r.id = $1::text::uuid AND l.round_id = r.id
           AND l.role = 'input' AND l.consumed_at IS NULL",
    )
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Finish<'a> {
    pub error: Option<&'a str>,
    pub delivery: Option<&'a str>,
    pub clear_control: bool,
    pub clear_checkpoint: bool,
    pub interrupted: bool,
}

pub(crate) async fn finish_round(
    tx: &mut Tx<'_>,
    id: &str,
    status: &str,
    finish: Finish<'_>,
) -> Result<(), Error> {
    query(FINISH_ROUND)
        .bind(id)
        .bind(status)
        .bind(finish.error)
        .bind(finish.delivery)
        .bind(finish.clear_control)
        .bind(finish.clear_checkpoint)
        .bind(finish.interrupted)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn pending_successor(tx: &mut Tx<'_>, id: &str, room: &str) -> Result<Option<String>, Error> {
    query_scalar(
        "SELECT id::text FROM public.conversation_rounds WHERE room_id = $2::text::uuid
                  AND id <> $1::text::uuid AND voice_session_id IS NULL AND status = 'FROZEN'
                  ORDER BY created_at, id LIMIT 1 FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(room)
    .fetch_optional(&mut **tx)
    .await
}

pub(crate) async fn merge_inputs(tx: &mut Tx<'_>, id: &str, target: &str) -> Result<(), Error> {
    let input: Vec<String> = query_scalar(
        "SELECT DISTINCT m.id::text, m.created_at FROM public.messenger_messages m
         JOIN public.conversation_round_messages l ON l.message_id = m.id
         WHERE l.round_id IN ($1::text::uuid, $2::text::uuid) AND l.role = 'input' AND l.consumed_at IS NULL
         ORDER BY m.created_at, m.id::text")
        .bind(id).bind(target).fetch_all(&mut **tx).await?;
    query("DELETE FROM public.conversation_round_messages WHERE round_id = $1::text::uuid AND role = 'input'")
        .bind(target).execute(&mut **tx).await?;
    query(
        "INSERT INTO public.conversation_round_messages (round_id, message_id, role, sequence)
           SELECT $1::text::uuid, message::uuid, 'input', position::int
           FROM unnest($2::text[]) WITH ORDINALITY AS input(message, position)",
    )
    .bind(target)
    .bind(input)
    .execute(&mut **tx)
    .await?;
    query("UPDATE public.conversation_rounds target
           SET source_round_id = coalesce(target.source_round_id, source.id),
               contact_memory_item_id = coalesce(target.contact_memory_item_id, source.contact_memory_item_id),
               requester_user_id = CASE WHEN target.requester_user_id = source.requester_user_id
                                        THEN target.requester_user_id END
           FROM public.conversation_rounds source
           WHERE source.id = $1::text::uuid AND target.id = $2::text::uuid")
        .bind(id).bind(target).execute(&mut **tx).await?;
    query("UPDATE public.conversation_rounds SET resolved_by_round_id = $2::text::uuid WHERE id = $1::text::uuid")
        .bind(id).bind(target).execute(&mut **tx).await?;
    Ok(())
}

pub(crate) async fn link_committed_reply(tx: &mut Tx<'_>, id: &str, room: &str) -> Result<Option<String>, Error> {
    let reply: Option<String> = query_scalar(
        "SELECT id::text FROM public.messenger_messages WHERE messenger_room_id = $2::text::uuid
         AND direction = 'outbound' AND status IN ('accepted', 'sent')
         AND metadata->>'conversation_round_id' = $1 AND (metadata->>'conversation_output_pending')::boolean IS TRUE
         ORDER BY created_at DESC LIMIT 1")
        .bind(id).bind(room).fetch_optional(&mut **tx).await?;
    let Some(reply) = reply else { return Ok(None) };
    query(
        "UPDATE public.messenger_messages m SET contact_memory_item_id = r.contact_memory_item_id,
                  metadata = m.metadata - 'conversation_output_pending'
           FROM public.conversation_rounds r WHERE r.id = $1::text::uuid AND m.id = $2::text::uuid",
    )
    .bind(id)
    .bind(&reply)
    .execute(&mut **tx)
    .await?;
    query("INSERT INTO public.conversation_round_messages (round_id, message_id, role, response_sequence, sequence)
           SELECT $1::text::uuid, $2::text::uuid, 'output', 1, coalesce(max(sequence), 0) + 1
           FROM public.conversation_round_messages WHERE round_id = $1::text::uuid AND role = 'output'
           ON CONFLICT (round_id, message_id) DO NOTHING")
        .bind(id).bind(&reply).execute(&mut **tx).await?;
    // Same exact Topic as the last linked input, including a deliberate null.
    query("WITH source AS (
               SELECT m.topic_id, m.topic_overridden FROM public.messenger_messages m
               JOIN public.conversation_round_messages l ON l.message_id = m.id
               WHERE l.round_id = $1::text::uuid AND l.role = 'input' ORDER BY l.sequence DESC LIMIT 1
           )
           UPDATE public.messenger_messages m SET topic_id = (SELECT topic_id FROM source),
                  topic_overridden = coalesce((SELECT topic_overridden FROM source), false)
           FROM public.conversation_round_messages l
           WHERE l.round_id = $1::text::uuid AND l.role = 'output' AND l.message_id = m.id")
        .bind(id).execute(&mut **tx).await?;
    Ok(Some(reply))
}

async fn freeze_interrupted(tx: &mut Tx<'_>, id: &str, control: bool) -> Result<(), Error> {
    query("UPDATE public.conversation_rounds SET status = 'FROZEN', last_error = NULL,
           response_only = response_only OR $2, control_action = CASE WHEN $2 THEN NULL ELSE control_action END,
           interrupted_at = CASE WHEN $2 THEN interrupted_at ELSE clock_timestamp() END,
           lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL WHERE id = $1::text::uuid")
        .bind(id).bind(control).execute(&mut **tx).await?;
    Ok(())
}

async fn recover_control(
    tx: &mut Tx<'_>,
    checkpoints: Option<&CheckpointReader>,
    row: &PgRow,
    room: &str,
    action: &str,
) -> Result<(), Error> {
    let id: &str = row.try_get("id")?;
    close_attempt(
        tx,
        id,
        if action == "stop" {
            "USER_STOPPED"
        } else {
            "USER_PAUSED"
        },
        None,
    )
    .await?;
    if action == "stop" {
        finish_round(
            tx,
            id,
            "CANCELLED",
            Finish {
                delivery: Some("SKIPPED"),
                clear_control: true,
                ..Finish::default()
            },
        )
        .await?;
        return consume_inputs(tx, id).await;
    }
    let successor = pending_successor(tx, id, room).await?;
    if action == "pause"
        && let Some(target) = successor
    {
        merge_inputs(tx, id, &target).await?;
        return finish_round(
            tx,
            id,
            "SUPERSEDED",
            Finish {
                clear_control: true,
                clear_checkpoint: true,
                ..Finish::default()
            },
        )
        .await;
    }
    let mut error = None;
    if action == "respond" && successor.is_none() {
        let reader = checkpoints.ok_or_else(|| Error::Protocol("missing Conversation scheduler checkpoint key".into()))?;
        if round_verdict(tx, reader, row).await? == RoundVerdict::Safe {
            return freeze_interrupted(tx, id, true).await;
        }
        error = Some(
            "The saved execution cannot safely resume; verify the previous tool effects first.",
        );
    }
    query("UPDATE public.conversation_rounds SET status = 'PAUSED', last_error = $2, control_action = NULL,
           lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL WHERE id = $1::text::uuid")
        .bind(id).bind(error).execute(&mut **tx).await?;
    Ok(())
}

pub(crate) async fn recover_round(
    tx: &mut Tx<'_>,
    checkpoints: Option<&CheckpointReader>,
    row: &PgRow,
    expired: bool,
) -> Result<Option<bool>, Error> {
    let id: &str = row.try_get("id")?;
    if expired && row.try_get::<bool, _>("voice")? {
        let error = Some("Voice transport lost its round lease.");
        close_attempt(tx, id, "INTERRUPTED", error).await?;
        finish_round(
            tx,
            id,
            "INTERRUPTED",
            Finish {
                error,
                interrupted: true,
                ..Finish::default()
            },
        )
        .await?;
        return Ok(Some(false));
    }
    let room: &str = row.try_get("room")?;
    // Conversation admission holds Room before inserting/enriching a successor.
    // Do not wait on a Room lock while retaining the expired round in reverse order.
    let room_lock = if expired {
        "SELECT true FROM public.messenger_rooms WHERE id = $1::text::uuid FOR UPDATE SKIP LOCKED"
    } else {
        "SELECT true FROM public.messenger_rooms WHERE id = $1::text::uuid FOR UPDATE"
    };
    if query_scalar::<_, bool>(room_lock)
        .bind(room)
        .fetch_optional(&mut **tx)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let effect: bool = row.try_get("effect_started")?;
    let checkpoint: bool = row.try_get("has_checkpoint")?;
    let retired = row.try_get::<&str, _>("driver_code")? != "internal"
        && !row.try_get::<bool, _>("native_voice")?
        && (effect || checkpoint);
    if let Some(action @ ("stop" | "pause" | "respond")) =
        row.try_get::<Option<&str>, _>("control_action")?
        && (!retired || action == "stop")
    {
        recover_control(tx, checkpoints, row, room, action).await?;
        return Ok(Some(false));
    }
    let sending = row.try_get::<&str, _>("delivery_state")? == "SENDING";
    let mut error = None;
    if sending {
        if link_committed_reply(tx, id, room).await?.is_some() {
            close_attempt(tx, id, "SUCCESS", None).await?;
            finish_round(
                tx,
                id,
                "SUCCEEDED",
                Finish {
                    delivery: Some("DELIVERED"),
                    clear_checkpoint: true,
                    ..Finish::default()
                },
            )
            .await?;
            consume_inputs(tx, id).await?;
            return Ok(Some(false));
        }
        error = Some(
            "Conversation worker stopped during response delivery; delivery must be reconciled."
                .to_owned(),
        );
    } else if retired {
        error = Some(
            "The previous conversation harness was retired. Send a new message to continue."
                .to_owned(),
        );
    } else if row.try_get::<bool, _>("inspect_checkpoint")? || effect {
        let reader = checkpoints.ok_or_else(|| Error::Protocol("missing Conversation scheduler checkpoint key".into()))?;
        error = round_verdict(tx, reader, row).await?.error();
    }
    if let Some(error) = error.as_deref() {
        close_attempt(tx, id, "ERROR", Some(error)).await?;
        finish_round(
            tx,
            id,
            "ERROR_RESOLVED",
            Finish {
                error: Some(error),
                delivery: if retired && !sending {
                    None
                } else if sending {
                    Some("UNKNOWN")
                } else {
                    Some("PENDING")
                },
                clear_control: retired && !sending,
                ..Finish::default()
            },
        )
        .await?;
        consume_inputs(tx, id).await?;
        return Ok(Some(false));
    }
    close_attempt(
        tx,
        id,
        "INTERRUPTED",
        Some("Conversation worker interrupted; execution will resume."),
    )
    .await?;
    if let Some(target) = pending_successor(tx, id, room).await? {
        if effect {
            finish_round(
                tx,
                id,
                "SUCCEEDED",
                Finish {
                    interrupted: true,
                    ..Finish::default()
                },
            )
            .await?;
            consume_inputs(tx, id).await?;
        } else {
            merge_inputs(tx, id, &target).await?;
            finish_round(
                tx,
                id,
                "SUPERSEDED",
                Finish {
                    interrupted: true,
                    ..Finish::default()
                },
            )
            .await?;
        }
        return Ok(Some(false));
    }
    freeze_interrupted(tx, id, false).await?;
    Ok(Some(true))
}

async fn claim_round(
    tx: &mut Tx<'_>,
    host: &mut Host<'_, impl BufRead, impl Write>,
    worker: &str,
    seconds: i32,
    catalog: Option<&ContactCatalog>,
) -> Result<Value, Error> {
    let expired_sql = format!(
        "{RECOVERY_ROUND} AND lease_owner IS DISTINCT FROM 'standalone-chat/v1'
                               AND lease_expires_at < clock_timestamp()
                               ORDER BY lease_expires_at, id LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED"
    );
    let recover = if let Some(expired) = query(&expired_sql).fetch_optional(&mut **tx).await? {
        match recover_round(tx, host.checkpoints, &expired, true).await? {
            Some(false) => return Ok(outcome("changed")),
            Some(true) => Some(expired),
            None => None,
        }
    } else {
        None
    };
    let row = if let Some(expired) = recover {
        expired
    } else if let Some(row) = query(NEXT_ROUND).fetch_optional(&mut **tx).await? {
        let id: &str = row.try_get("id")?;
        // Check membership after locking: an input committed during selection is visible now.
        if !query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM public.conversation_round_messages
             WHERE round_id = $1::text::uuid AND role = 'input')",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await?
        {
            finish_round(tx, id, "CANCELLED", Finish::default()).await?;
            return Ok(outcome("changed"));
        }
        row
    } else {
        return Ok(outcome("idle"));
    };
    let id: &str = row.try_get("id")?;
    if row.try_get::<&str, _>("driver_code")? != "internal"
        && !row.try_get::<bool, _>("native_voice")?
        && (row.try_get::<bool, _>("effect_started")?
            || row.try_get::<bool, _>("has_checkpoint")?)
    {
        finish_round(tx, id, "ERROR_RESOLVED", Finish {
            error: Some("The previous conversation harness was retired. Send a new message to continue."),
            clear_control: true, ..Finish::default()
        }).await?;
        consume_inputs(tx, id).await?;
        return Ok(outcome("changed"));
    }
    let allowed = if row.try_get::<bool, _>("contact")? {
        let verdict = if let Some(catalog) = catalog {
            crate::contact_gate::authorize(
                tx,
                catalog,
                id,
                row.try_get("room")?,
                None,
                host.checkpoints,
            )
            .await?
        } else {
            InboundVerdict::Delegate
        };
        match verdict {
            InboundVerdict::Allowed => true,
            InboundVerdict::Denied => false,
            InboundVerdict::Delegate => host.flag("round-contact", id)?,
        }
    } else {
        true
    };
    if !allowed {
        query("UPDATE public.conversation_rounds SET status = 'PAUSED',
               driver_code = CASE WHEN voice_session_id IS NOT NULL AND driver_code = 'rust_task_pilot'
                                  THEN driver_code ELSE 'internal' END,
               contact_authorization_pending = true, lease_token = NULL, lease_owner = NULL, lease_expires_at = NULL
               WHERE id = $1::text::uuid").bind(id).execute(&mut **tx).await?;
        return Ok(outcome("changed"));
    }
    let lease = claim_frozen(tx, id, worker, seconds).await?;
    Ok(json!({"state":"claimed","claim":{"id":id,"lease":lease}}))
}

pub(crate) async fn claim_frozen(tx: &mut Tx<'_>, id: &str, worker: &str, seconds: i32) -> Result<String, Error> {
    query_scalar(CLAIM_ROUND)
        .bind(id)
        .bind(worker)
        .bind(seconds)
        .fetch_one(&mut **tx)
        .await
}

async fn claim_deep(
    tx: &mut Tx<'_>,
    host: &mut Host<'_, impl BufRead, impl Write>,
    seconds: i32,
    limit: i64,
    scoped_drivers: &[String],
) -> Result<Value, Error> {
    let mut recovered = Vec::new();
    for row in query(EXPIRED_DEEP).bind(limit).fetch_all(&mut **tx).await? {
        let id: &str = row.try_get("id")?;
        let room: &str = row.try_get("room")?;
        let session: &str = row.try_get("session")?;
        let driver: &str = row.try_get("driver_code")?;
        let receipt: Option<String> = query_scalar(DEEP_RECEIPT)
            .bind(row.try_get::<&str, _>("message")?)
            .bind(room)
            .bind(session)
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?;
        let state = if receipt.is_some() {
            query("UPDATE public.deep_sessions SET native_session = NULL, native_history = NULL WHERE id = $1::text::uuid")
                .bind(session).execute(&mut **tx).await?;
            "completed"
        } else if row.try_get::<&str, _>("state")? == "running"
            && !row.try_get::<bool, _>("stop_requested")?
            && row.try_get::<bool, _>("has_checkpoint")?
            && scoped_drivers.iter().any(|code| code == driver)
        {
            if scheduler_recovery::supports_deep(driver) {
                let store: String = query_scalar(
                    "SELECT encrypted_checkpoint FROM public.deep_submissions WHERE id = $1::text::uuid",
                ).bind(id).fetch_one(&mut **tx).await?;
                scheduler_recovery::deep(host.checkpoints()?, &store, driver, id, session)
            } else {
                match host.fact("deep-checkpoint", id)?["state"].as_str() {
                    Some("waiting_approval") => "waiting_approval",
                    Some("queued") => "queued",
                    Some("interrupted") => "interrupted",
                    _ => return Err(Error::Protocol("invalid Deep checkpoint verdict".into())),
                }
            }
        } else {
            "interrupted"
        };
        query("UPDATE public.deep_submissions SET state = $2, lease_until = NULL, lease_token = NULL,
                      response_message_id = coalesce($3::text::uuid, response_message_id) WHERE id = $1::text::uuid")
            .bind(id).bind(state).bind(receipt).execute(&mut **tx).await?;
        recovered.push(
            json!({"id":id,"room":room,"session":session,"agent":row.try_get::<i32, _>("agent_id")?,
                             "driver":driver,"state":state}),
        );
    }
    let claim = if let Some(row) = query(NEXT_DEEP).fetch_optional(&mut **tx).await? {
        let id: &str = row.try_get("id")?;
        let room: &str = row.try_get("room")?;
        // Refresh the session predicate after obtaining both row locks.
        let lease: Option<String> = query_scalar(
            "UPDATE public.deep_submissions d SET state = 'running', lease_token = gen_random_uuid(),
                   lease_until = clock_timestamp() + make_interval(secs => $2::int)
             WHERE d.id = $1::text::uuid AND d.state = 'queued'
               AND NOT EXISTS (SELECT 1 FROM public.deep_submissions active WHERE active.session_id = d.session_id
                   AND active.state IN ('running', 'steering', 'waiting_approval'))
             RETURNING lease_token::text")
            .bind(id).bind(seconds).fetch_optional(&mut **tx).await?;
        lease.map(|lease| json!({"id":id,"room":room,"lease":lease}))
    } else {
        None
    };
    Ok(
        json!({"state":if claim.is_some() { "claimed" } else { "idle" },"claim":claim,"recovered":recovered}),
    )
}

pub(crate) async fn renew_round(tx: &mut Tx<'_>, id: &str, lease: &str, seconds: i32) -> Result<Value, Error> {
    if query_scalar::<_, bool>(
        "SELECT true FROM public.conversation_rounds WHERE id = $1::text::uuid
                                AND lease_token = $2::text::uuid FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(lease)
    .fetch_optional(&mut **tx)
    .await?
    .is_none()
    {
        return Ok(outcome("lost"));
    }
    let owned: Option<bool> = query_scalar(
        "UPDATE public.conversation_rounds SET lease_expires_at = clock_timestamp() + make_interval(secs => $3::int)
         WHERE id = $1::text::uuid AND lease_token = $2::text::uuid AND lease_expires_at > clock_timestamp()
         AND status IN ('CLAIMED', 'RUNNING') RETURNING true")
        .bind(id).bind(lease).bind(seconds).fetch_optional(&mut **tx).await?;
    Ok(outcome(if owned.is_some() { "running" } else { "lost" }))
}

async fn renew_deep(tx: &mut Tx<'_>, id: &str, lease: &str, seconds: i32) -> Result<Value, Error> {
    if query_scalar::<_, bool>(
        "SELECT true FROM public.deep_submissions WHERE id = $1::text::uuid
                                AND lease_token = $2::text::uuid FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(lease)
    .fetch_optional(&mut **tx)
    .await?
    .is_none()
    {
        return Ok(outcome("lost"));
    }
    let stop: Option<bool> = query_scalar(
        "UPDATE public.deep_submissions SET lease_until = clock_timestamp() + make_interval(secs => $3::int)
         WHERE id = $1::text::uuid AND lease_token = $2::text::uuid AND lease_until > clock_timestamp()
         AND state = 'running' RETURNING stop_requested")
        .bind(id).bind(lease).bind(seconds).fetch_optional(&mut **tx).await?;
    Ok(outcome(match stop {
        Some(false) => "running",
        Some(true) => "stop",
        None => "lost",
    }))
}

async fn interrupt_round(
    tx: &mut Tx<'_>,
    host: &mut Host<'_, impl BufRead, impl Write>,
    id: &str,
    lease: &str,
) -> Result<Value, Error> {
    let sql = format!(
        "{RECOVERY_ROUND} AND id = $1::text::uuid AND lease_token = $2::text::uuid FOR NO KEY UPDATE"
    );
    let row = query(&sql)
        .bind(id)
        .bind(lease)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else {
        return Ok(outcome("idle"));
    };
    recover_round(tx, host.checkpoints, &row, false).await?;
    Ok(outcome("changed"))
}

async fn return_deep(tx: &mut Tx<'_>, id: &str, lease: &str) -> Result<Value, Error> {
    let row = query("UPDATE public.deep_submissions d SET lease_token = NULL, lease_until = NULL,
                     state = CASE WHEN d.stop_requested THEN 'interrupted' ELSE 'queued' END
                     FROM public.deep_sessions s WHERE d.session_id = s.id AND d.id = $1::text::uuid
                     AND d.lease_token = $2::text::uuid AND d.state = 'running'
                     RETURNING s.id::text AS session, s.room_id::text AS room, s.agent_id, s.driver_code, d.state")
        .bind(id).bind(lease).fetch_optional(&mut **tx).await?;
    let Some(row) = row else {
        return Ok(outcome("idle"));
    };
    Ok(json!({"state":"changed","recovered":[{
        "id":id,"session":row.try_get::<&str, _>("session")?,"room":row.try_get::<&str, _>("room")?,
        "agent":row.try_get::<i32, _>("agent_id")?,"driver":row.try_get::<&str, _>("driver_code")?,
        "state":row.try_get::<&str, _>("state")?,
    }]}))
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let startup: Startup = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Conversation scheduler configuration")?;
    let checkpoints = startup
        .key
        .as_deref()
        .map(|key| {
            CheckpointReader::new(key).ok_or("invalid Conversation scheduler checkpoint key")
        })
        .transpose()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Conversation scheduler")?;
    let mut db = match runtime.block_on(
        startup
            .database
            .connect_for_write("galaris-conversation-scheduler"),
    ) {
        Ok(db) => db,
        Err(message) => {
            send(output, json!({"kind":"error","message":message}))?;
            return Ok(());
        }
    };
    send(output, json!({"kind":"ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Conversation scheduler input")?
        .is_empty()
    {
        let request: Request = serde_json::from_value(receive(input)?)
            .map_err(|_| "invalid Conversation scheduler request")?;
        let mut host = Host {
            input,
            output,
            checkpoints: checkpoints.as_ref(),
        };
        let result = runtime.block_on(async {
            let mut tx = db.begin().await?;
            let result = match request {
                Request::ClaimRound {
                    worker,
                    seconds,
                    contact_catalog,
                } => {
                    claim_round(
                        &mut tx,
                        &mut host,
                        &worker,
                        seconds,
                        contact_catalog.as_ref(),
                    )
                    .await
                }
                Request::ClaimDeep {
                    seconds,
                    recovery_limit,
                    scoped_drivers,
                } => claim_deep(&mut tx, &mut host, seconds, recovery_limit, &scoped_drivers).await,
                Request::RenewRound { id, lease, seconds } => {
                    renew_round(&mut tx, &id, &lease, seconds).await
                }
                Request::RenewDeep { id, lease, seconds } => {
                    renew_deep(&mut tx, &id, &lease, seconds).await
                }
                Request::InterruptRound { id, lease } => {
                    interrupt_round(&mut tx, &mut host, &id, &lease).await
                }
                Request::ReturnDeep { id, lease } => return_deep(&mut tx, &id, &lease).await,
            };
            match result {
                Ok(result) => {
                    tx.commit().await?;
                    Ok(result)
                }
                Err(error) => {
                    let _ = tx.rollback().await;
                    Err(error)
                }
            }
        });
        match result {
            Ok(result) => send(output, json!({"kind":"settled","outcome":result}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind":"error","message":startup.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}
