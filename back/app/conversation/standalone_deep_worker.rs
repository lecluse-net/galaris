//! Own the standalone Deep lease from physical admission to a Messenger receipt.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use galaris_database::{Error, PgPool, Row, Settings, query, query_scalar};
use galaris_llm::{
    conversation_admission::{
        ConversationAuthorizer, ConversationCall, ConversationProof, ConversationSource,
    },
    standalone_responses::{Completed, deep as wire},
};
use galaris_messenger::{
    contact_access::{ContactCatalog, InboundVerdict, authorize_inbound},
    standalone_room_read::native_chat_globally_enabled,
    standalone_room_write::{Target, lock_target, publish_deep_reply},
};
use serde_json::{Value, json};
use tokio::{
    sync::watch,
    time::{MissedTickBehavior, interval},
};

use super::{
    LEASE_SECONDS, MAX_INPUT_BYTES, ParameterEncryption, Selection, Site, TARGET_REF, Tx, command,
    lock_effective_privilege, site,
};
use crate::{
    ConversationAuthorization, checkpoint_codec::CheckpointReader,
    standalone_deep_events as live_events,
};

const TICK: Duration = Duration::from_millis(300);

struct DeepAuthority;

impl ConversationAuthorizer for DeepAuthority {
    type CheckpointReader = CheckpointReader;

    fn checkpoint_reader(key: &str) -> Option<CheckpointReader> {
        ConversationAuthorization::checkpoint_reader(key)
    }

    fn waits_for_authorization(
        reader: &CheckpointReader,
        record: &str,
    ) -> Result<bool, &'static str> {
        ConversationAuthorization::waits_for_authorization(reader, record)
    }

    async fn native_access(
        tx: &mut Tx<'_>,
        call: ConversationCall<'_>,
        proof: &ConversationProof,
        catalog: &Value,
        _: Option<&CheckpointReader>,
    ) -> Result<Option<bool>, Error> {
        let ConversationSource::Deep { submission, .. } = call.source else {
            return Ok(Some(false));
        };
        let Some(room) = proof.access["room_id"].as_str() else {
            return Ok(Some(false));
        };
        if proof.checkpoint.is_some()
            || proof.access["workspace_bound"] != false
            || !proof.access["workspace_id"].is_null()
            || proof.access["driver_code"] != "internal"
            || proof.requester.is_none()
            || Selection::from_snapshot(&proof.access["target"]).is_none_or(|selection| {
                selection.model != call.model_id
                    || selection.provider.effort() != call.reasoning_effort
            })
        {
            return Ok(Some(false));
        }
        let message = query_scalar::<_, String>(
            "SELECT d.message_id::text FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
              JOIN public.messenger_messages m ON m.id=d.message_id
             WHERE d.id=$1::text::uuid AND d.encrypted_checkpoint IS NULL AND s.room_id=$2::text::uuid
               AND m.messenger_room_id=s.room_id AND m.requester_user_id=s.requester_user_id
               AND m.direction='inbound' AND m.platform='internal' AND m.status='admitted'",
        ).bind(submission).bind(room).fetch_optional(&mut **tx).await?;
        let Some(message) = message else {
            return Ok(Some(false));
        };
        let catalog: ContactCatalog = serde_json::from_value(catalog.clone())
            .map_err(|_| Error::Protocol("invalid native Deep Messenger catalogue".into()))?;
        Ok(Some(matches!(
            authorize_inbound(tx, &catalog, room, Some(call.agent_id), &[message], None).await?,
            InboundVerdict::Allowed
        )))
    }

    async fn inspect(
        tx: &mut Tx<'_>,
        call: ConversationCall<'_>,
        lock: bool,
    ) -> Result<Result<ConversationProof, &'static str>, Error> {
        ConversationAuthorization::inspect(tx, call, lock).await
    }
}

struct Claim {
    id: String,
    session: String,
    room: String,
    input: String,
    lease: String,
    agent: i32,
    requester: i32,
    selection: Selection,
}

impl Claim {
    fn slot(&self) -> wire::Slot<'_> {
        wire::Slot {
            session: &self.session,
            submission: &self.id,
            lease: &self.lease,
            agent: self.agent,
            model: self.selection.model,
            provider: self.selection.provider,
        }
    }
}

async fn claim(pool: &PgPool) -> Result<Option<Claim>, Error> {
    let mut tx = pool.begin().await?;
    let row = query(
        "SELECT d.id::text,d.message_id::text AS input,s.id::text AS session,s.room_id::text AS room,
                s.agent_id,s.requester_user_id,s.target
           FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
           JOIN public.messenger_messages m ON m.id=d.message_id
          WHERE d.state='queued' AND NOT d.stop_requested AND d.lease_token IS NULL
            AND d.lease_until IS NULL AND d.encrypted_checkpoint IS NULL AND d.inference_admission IS NULL
            AND s.driver_code='internal' AND s.target->>'target_ref'=$1 AND s.closed_at IS NULL
            AND NOT EXISTS (SELECT FROM public.deep_submissions active WHERE active.session_id=s.id
                AND active.state IN ('running','steering','waiting_approval'))
          ORDER BY m.journal_position LIMIT 1 FOR NO KEY UPDATE OF d,s SKIP LOCKED",
    ).bind(TARGET_REF).fetch_optional(&mut *tx).await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id: String = row.try_get("id")?;
    let session: String = row.try_get("session")?;
    let Some(selection) = Selection::from_snapshot(&row.try_get("target")?) else {
        return Err(Error::Protocol(
            "Invalid standalone Deep target snapshot".into(),
        ));
    };
    let lease = query_scalar(
        "UPDATE public.deep_submissions d SET state='running',lease_token=gen_random_uuid(),
                lease_until=clock_timestamp()+make_interval(secs=>$2::int)
          WHERE d.id=$1::text::uuid AND d.state='queued' AND NOT d.stop_requested
            AND NOT EXISTS (SELECT FROM public.deep_submissions active WHERE active.session_id=$3::text::uuid
                AND active.state IN ('running','steering','waiting_approval'))
          RETURNING lease_token::text",
    ).bind(&id).bind(LEASE_SECONDS).bind(&session).fetch_optional(&mut *tx).await?;
    let Some(lease) = lease else {
        return Ok(None);
    };
    let claim = Claim {
        id,
        session,
        lease,
        selection,
        room: row.try_get("room")?,
        input: row.try_get("input")?,
        agent: row.try_get("agent_id")?,
        requester: row.try_get("requester_user_id")?,
    };
    live_events::state(&mut tx, &claim.room, &claim.id, &claim.input).await?;
    tx.commit().await?;
    Ok(Some(claim))
}

async fn owner_target(tx: &mut Tx<'_>, claim: &Claim) -> Result<Option<Target>, Error> {
    // Match HTTP lock order: current user privilege, canonical room, then lease.
    if !lock_effective_privilege(tx, claim.requester, Some(claim.selection.role), "CHAT_SEND")
        .await?
        || !native_chat_globally_enabled(tx).await?
    {
        return Ok(None);
    }
    Ok(lock_target(tx, claim.requester, &claim.room)
        .await?
        .filter(|target| {
            target.active && target.agent == claim.agent && target.room_topic.is_none()
        }))
}

async fn live_lease(tx: &mut Tx<'_>, claim: &Claim) -> Result<Option<bool>, Error> {
    query_scalar(
        "SELECT d.stop_requested FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
          WHERE d.id=$1::text::uuid AND d.lease_token=$2::text::uuid AND s.id=$3::text::uuid
            AND d.state='running' AND d.lease_until>clock_timestamp() AND d.message_id=$4::text::uuid
            AND d.encrypted_checkpoint IS NULL AND s.target=$5 AND s.room_id=$6::text::uuid
            AND s.driver_code='internal' AND s.agent_id=$7 AND s.requester_user_id=$8 AND s.closed_at IS NULL
            AND NOT s.workspace_bound AND s.workspace_id IS NULL AND s.native_session IS NULL
            AND s.native_history IS NULL AND s.control_credential IS NULL AND s.inference_credential IS NULL
          FOR NO KEY UPDATE OF d,s",
    ).bind(&claim.id).bind(&claim.lease).bind(&claim.session).bind(&claim.input)
     .bind(claim.selection.snapshot()).bind(&claim.room).bind(claim.agent).bind(claim.requester)
     .fetch_optional(&mut **tx).await
}

struct Context {
    prompt: String,
    history: Value,
    instructions: String,
}

async fn context(
    tx: &mut Tx<'_>,
    target: &Target,
    claim: &Claim,
) -> Result<Option<Context>, Error> {
    let anchor = query(
        "SELECT m.journal_position,m.text,m.metadata->>'language' AS language,
                a.first_name,a.last_name,a.personality,a.job_description
           FROM public.messenger_messages m JOIN public.agents a ON a.id=$7 AND a.deleted_at IS NULL
          WHERE m.id=$1::text::uuid AND m.messenger_room_id=$2::text::uuid AND m.connection_id=$3
            AND m.service_id=$4 AND m.requester_user_id=$5 AND m.sender_messenger_user_id=$6::text::uuid
            AND m.direction='inbound' AND m.platform='internal' AND m.status='admitted' AND m.deleted_at IS NULL
            AND m.attachments='[]'::jsonb AND m.topic_id IS NULL AND m.reply_to IS NULL
            AND coalesce(m.metadata->'resource_uris','[]'::jsonb)='[]'::jsonb
            AND NOT EXISTS (SELECT FROM public.messenger_message_files f WHERE f.message_id=m.id)
          FOR SHARE OF m,a",
    ).bind(&claim.input).bind(&claim.room).bind(target.connection).bind(target.service)
     .bind(target.requester).bind(&target.human_id).bind(target.agent).fetch_optional(&mut **tx).await?;
    let Some(anchor) = anchor else {
        return Ok(None);
    };
    let raw: String = anchor.try_get("text")?;
    let prompt = command(&raw).unwrap_or(&raw);
    if prompt.trim().is_empty() || prompt.len() > MAX_INPUT_BYTES {
        return Ok(None);
    }
    let language: &str = anchor.try_get("language")?;
    let instruction_parts = [
        anchor.try_get::<Option<&str>, _>("personality")?,
        anchor.try_get::<Option<&str>, _>("job_description")?,
    ];
    let agent_instructions = instruction_parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let instructions = format!(
        "You are {} {}, the agent in this private Deep chat. Reply in the conversation language ({language}) unless asked otherwise. \
         You have no tools in this turn. Respond directly in text.\n\n{agent_instructions}",
        anchor.try_get::<&str, _>("first_name")?,
        anchor.try_get::<&str, _>("last_name")?,
    );
    let previous = query(
        "SELECT m.text AS input,r.text AS output FROM public.deep_submissions d
           JOIN public.messenger_messages m ON m.id=d.message_id AND m.messenger_room_id=$2::text::uuid
           JOIN public.messenger_messages r ON r.id=d.response_message_id AND r.messenger_room_id=m.messenger_room_id
          WHERE d.session_id=$1::text::uuid AND d.state='completed' AND m.journal_position<$3
            AND m.connection_id=$4 AND m.service_id=$5 AND m.requester_user_id=$6
            AND m.sender_messenger_user_id=$7::text::uuid AND r.sender_messenger_user_id=$8::text::uuid
            AND m.deleted_at IS NULL AND r.deleted_at IS NULL
            AND m.platform='internal' AND r.platform='internal' AND m.direction='inbound' AND r.direction='outbound'
            AND m.status='admitted' AND r.status='accepted' AND r.reply_to=m.remote_message_id
            AND r.connection_id=m.connection_id AND r.service_id=m.service_id
            AND r.metadata->>'deep_session'=$1 AND r.metadata->>'deep_submission'=d.id::text
          ORDER BY m.journal_position DESC LIMIT 8",
    ).bind(&claim.session).bind(&claim.room).bind(anchor.try_get::<i64, _>("journal_position")?)
     .bind(target.connection).bind(target.service).bind(target.requester).bind(&target.human_id)
     .bind(&target.recipient_id).fetch_all(&mut **tx).await?;
    let mut history = vec![json!({"role":"system","content":instructions})];
    for row in previous.into_iter().rev() {
        let user: String = row.try_get("input")?;
        let input: String = command(&user).unwrap_or(&user).chars().take(3000).collect();
        let reply: String = row.try_get("output")?;
        let output: String = reply.chars().take(3000).collect();
        history.push(json!({"role":"user","content":input}));
        history.push(json!({"role":"assistant","content":output}));
    }
    history.push(json!({"role":"user","content":prompt}));
    Ok(Some(Context {
        prompt: prompt.into(),
        history: json!(history),
        instructions,
    }))
}

async fn prepare(
    pool: &PgPool,
    claim: &Claim,
    encryption: &ParameterEncryption,
) -> Result<Option<wire::Submission>, Error> {
    let mut tx = pool.begin().await?;
    let Some(target) = owner_target(&mut tx, claim).await? else {
        return Ok(None);
    };
    if live_lease(&mut tx, claim).await? != Some(false) {
        return Ok(None);
    }
    let Site::Ready {
        selection,
        model,
        key,
    } = site(&mut tx, &target, claim.selection.role, encryption, true).await?
    else {
        return Ok(None);
    };
    if selection != claim.selection {
        return Ok(None);
    }
    let Some(context) = context(&mut tx, &target, claim).await? else {
        return Ok(None);
    };
    let count = query(
        "UPDATE public.deep_submissions SET inference_admission=$3 WHERE id=$1::text::uuid
          AND lease_token=$2::text::uuid AND inference_admission IS NULL AND NOT stop_requested",
    ).bind(&claim.id).bind(&claim.lease).bind(json!({
        "model_id":model.id(),"model_code":model.code(),"reasoning_effort":selection.provider.effort(),
        "request_limit":1,"claim":claim.lease,
    })).execute(&mut *tx).await?.rows_affected();
    if count != 1 {
        return Ok(None);
    }
    let result = wire::reserve::<DeepAuthority>(
        &mut tx,
        &claim.slot(),
        model,
        &key,
        context.history,
        &context.prompt,
        &context.instructions,
    )
    .await?;
    if result.is_some() {
        tx.commit().await?;
    }
    Ok(result)
}

async fn heartbeat(pool: &PgPool, claim: &Claim) -> Result<Option<bool>, Error> {
    query_scalar(
        "UPDATE public.deep_submissions SET lease_until=clock_timestamp()+make_interval(secs=>$3::int)
          WHERE id=$1::text::uuid AND state='running' AND lease_token=$2::text::uuid AND lease_until>clock_timestamp()
          RETURNING stop_requested",
    ).bind(&claim.id).bind(&claim.lease).bind(LEASE_SECONDS).fetch_optional(pool).await
}

async fn event(
    tx: &mut Tx<'_>,
    submission: &str,
    kind: &str,
    payload: &Value,
) -> Result<(), Error> {
    query(
        "WITH item AS (UPDATE public.deep_submissions SET last_sequence=last_sequence+1
          WHERE id=$1::text::uuid RETURNING id,last_sequence)
         INSERT INTO public.deep_events (id,submission_id,sequence,kind,payload)
         SELECT gen_random_uuid(),id,last_sequence,$2,$3 FROM item",
    )
    .bind(submission)
    .bind(kind)
    .bind(payload)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn finish_state(
    tx: &mut Tx<'_>,
    id: &str,
    state: &str,
    response: Option<&str>,
) -> Result<(), Error> {
    query(
        "UPDATE public.deep_submissions SET state=$2,response_message_id=$3::text::uuid,lease_until=NULL,lease_token=NULL
          WHERE id=$1::text::uuid AND state='running'",
    ).bind(id).bind(state).bind(response).execute(&mut **tx).await?;
    Ok(())
}

async fn settle(
    pool: &PgPool,
    settings: &Settings,
    claim: &Claim,
    result: Option<Completed>,
    interrupted: bool,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let mut tx = pool.begin().await.map_err(db)?;
    let target = if interrupted {
        None
    } else {
        owner_target(&mut tx, claim).await.map_err(db)?
    };
    let Some(stopped) = live_lease(&mut tx, claim).await.map_err(db)? else {
        return Ok(());
    };
    let response = if let Some(result) = result {
        wire::record(&mut tx, settings, &claim.slot(), result).await?
    } else {
        None
    };
    if interrupted || stopped {
        finish_state(&mut tx, &claim.id, "interrupted", None)
            .await
            .map_err(db)?;
        live_events::state(&mut tx, &claim.room, &claim.id, &claim.input)
            .await
            .map_err(db)?;
    } else if let (Some(target), Some(text)) = (target, response) {
        let response = publish_deep_reply(
            &mut tx,
            &target,
            &claim.session,
            &claim.id,
            &claim.input,
            &text,
        )
        .await
        .map_err(db)?;
        // Deep's public event contract emits chunks of at most 4,000 characters.
        let mut chars = text.chars();
        loop {
            let part: String = chars.by_ref().take(4000).collect();
            if part.is_empty() {
                break;
            }
            event(&mut tx, &claim.id, "text", &json!({"content":part}))
                .await
                .map_err(db)?;
        }
        finish_state(&mut tx, &claim.id, "completed", Some(&response))
            .await
            .map_err(db)?;
        live_events::output(&mut tx, &claim.room, &claim.id, &response)
            .await
            .map_err(db)?;
    } else {
        event(
            &mut tx,
            &claim.id,
            "failure",
            &json!({"code":"runtime","http_status":null}),
        )
        .await
        .map_err(db)?;
        finish_state(&mut tx, &claim.id, "failed", None)
            .await
            .map_err(db)?;
        live_events::state(&mut tx, &claim.room, &claim.id, &claim.input)
            .await
            .map_err(db)?;
    }
    tx.commit().await.map_err(db)
}

async fn expire(pool: &PgPool, settings: &Settings) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let mut tx = pool.begin().await.map_err(db)?;
    let row = query(
        "SELECT d.id::text,d.message_id::text AS input,d.session_id::text AS session,
                d.lease_token::text AS lease,s.agent_id,s.room_id::text AS room,s.target
          FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
         WHERE d.state='running' AND d.lease_until<=clock_timestamp() AND d.lease_token IS NOT NULL
           AND d.encrypted_checkpoint IS NULL AND s.target->>'target_ref'=$1 AND s.driver_code='internal'
         ORDER BY d.lease_until LIMIT 1 FOR NO KEY UPDATE OF d SKIP LOCKED",
    ).bind(TARGET_REF).fetch_optional(&mut *tx).await.map_err(db)?;
    if let Some(row) = row {
        let id: String = row.try_get("id").map_err(db)?;
        let Some(selection) = Selection::from_snapshot(&row.try_get("target").map_err(db)?) else {
            return Err("Invalid standalone Deep recovery target snapshot".into());
        };
        let slot = wire::Slot {
            session: row.try_get("session").map_err(db)?,
            submission: &id,
            lease: row.try_get("lease").map_err(db)?,
            agent: row.try_get("agent_id").map_err(db)?,
            model: selection.model,
            provider: selection.provider,
        };
        wire::record(&mut tx, settings, &slot, Completed::ambiguous()).await?;
        event(
            &mut tx,
            &id,
            "failure",
            &json!({"code":"effect_unknown","http_status":null}),
        )
        .await
        .map_err(db)?;
        finish_state(&mut tx, &id, "interrupted", None)
            .await
            .map_err(db)?;
        live_events::state(
            &mut tx,
            row.try_get("room").map_err(db)?,
            &id,
            row.try_get("input").map_err(db)?,
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
    }
    Ok(())
}

enum Outcome {
    Received(Completed),
    Interrupted,
    Lost,
}

async fn receive(
    pool: &PgPool,
    claim: &Claim,
    request: wire::Submission,
    stop: &mut watch::Receiver<bool>,
    accepting: &AtomicBool,
) -> Result<Outcome, Error> {
    if *stop.borrow() {
        accepting.store(false, Ordering::Release);
        return Ok(Outcome::Interrupted);
    }
    if heartbeat(pool, claim).await? != Some(false) {
        return Ok(Outcome::Interrupted);
    }
    let call = request.send();
    tokio::pin!(call);
    let mut tick = interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => {
                if stop.has_changed().is_err() || *stop.borrow() {
                    accepting.store(false, Ordering::Release);
                    return Ok(Outcome::Interrupted);
                }
            },
            _ = tick.tick() => match heartbeat(pool, claim).await? {
                Some(false) => {},
                Some(true) => return Ok(Outcome::Interrupted),
                None => return Ok(Outcome::Lost),
            },
            result = &mut call => return Ok(Outcome::Received(result)),
        }
    }
}

pub(super) async fn run(
    pool: PgPool,
    settings: Settings,
    encryption: &ParameterEncryption,
    mut stop: watch::Receiver<bool>,
    accepting: &AtomicBool,
) -> Result<(), String> {
    let db = |error| settings.diagnostic(&error);
    let mut tick = interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    while !*stop.borrow() {
        tokio::select! {
            biased;
            change = stop.changed() => {
                if change.is_err() { break; }
                continue;
            },
            _ = tick.tick() => {}
        }
        expire(&pool, &settings).await?;
        let Some(claim) = claim(&pool).await.map_err(db)? else {
            continue;
        };
        let request = prepare(&pool, &claim, encryption).await.map_err(db)?;
        let Some(request) = request else {
            settle(&pool, &settings, &claim, None, *stop.borrow()).await?;
            continue;
        };
        match receive(&pool, &claim, request, &mut stop, accepting)
            .await
            .map_err(db)?
        {
            Outcome::Received(result) => {
                settle(&pool, &settings, &claim, Some(result), false).await?
            }
            Outcome::Interrupted => {
                settle(
                    &pool,
                    &settings,
                    &claim,
                    Some(Completed::interrupted()),
                    true,
                )
                .await?
            }
            Outcome::Lost => {}
        }
    }
    Ok(())
}
