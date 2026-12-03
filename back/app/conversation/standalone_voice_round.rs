//! A live Browser Voice round, using the existing Conversation lease and
//! physical inference ledger. No text Chat submission or worker fallback.

use galaris_agent::execution::AIResult;
use galaris_database::{Acquire, Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_llm::{
    conversation_admission::{
        ConversationAuthorizer, ConversationCall, ConversationProof, ConversationSource,
    },
    standalone_conversation as wire,
    standalone_responses::{Completed, Submission},
};
use galaris_messenger::standalone_voice_journal as journal;
use galaris_params::ParameterEncryption;
use serde_json::{Value, json};

use crate::{
    ConversationAuthorization, checkpoint_codec::CheckpointReader, scheduler_storage as scheduler,
};

type Tx<'a> = Transaction<'a, Postgres>;
const LEASE_SECONDS: i32 = 45;
const MAX_TRANSCRIPT_BYTES: usize = 64 * 1024;

pub struct VoiceRound {
    session: String,
    room: String,
    locator: String,
    connection: i32,
    agent: i32,
    requester: i32,
    id: String,
    lease: String,
    topic: Option<String>,
}

pub enum Start {
    Declined,
    Started(VoiceRound),
}

impl VoiceRound {
    pub fn id(&self) -> &str {
        &self.id
    }

    fn provider_owner(&self) -> wire::voice_failover::Owner<'_> {
        wire::voice_failover::Owner { round:&self.id, session:&self.session, agent:self.agent, requester:self.requester }
    }

    fn room(&self) -> journal::Room<'_> {
        journal::Room {
            id: &self.room,
            external_id: &self.locator,
            connection: self.connection,
            agent: self.agent,
            requester: self.requester,
        }
    }
}

/// Record one final, nonempty transcript and its input link together. A stop
/// or stale owner cannot allocate a sequence or create an orphan transcript.
pub async fn start(
    tx: &mut Tx<'_>,
    session: &str,
    room: &journal::Room<'_>,
    language: &str,
    transcript: &str,
) -> Result<Start, Error> {
    let transcript = transcript.trim();
    if transcript.is_empty()
        || transcript.len() > MAX_TRANSCRIPT_BYTES
        || language.is_empty()
        || language.chars().count() > 10
        || language.contains('\0')
    {
        return Ok(Start::Declined);
    }
    let mut work = tx.begin().await?;
    let live = query(
        "SELECT s.next_sequence,r.topic_id::text FROM public.voice_sessions s
           JOIN public.messenger_rooms r ON r.id=s.messenger_room_id
           JOIN public.connections c ON c.id=r.connection_id
           JOIN public.agents a ON a.id=c.agent_id
          WHERE s.id=$1::text::uuid AND s.messenger_room_id=$2::text::uuid AND s.requester_user_id=$3
            AND s.status='ACTIVE' AND s.deleted_at IS NULL AND r.deleted_at IS NULL
            AND r.external_id=$4 AND c.id=$5 AND c.agent_id=$6 AND c.active
            AND a.deleted_at IS NULL AND a.agent_driver='internal'
          FOR UPDATE OF r,s FOR SHARE OF c,a",
    ).bind(session).bind(room.id).bind(room.requester).bind(room.external_id).bind(room.connection)
        .bind(room.agent).fetch_optional(&mut *work).await?;
    let Some(live) = live else {
        work.rollback().await?;
        return Ok(Start::Declined);
    };
    if query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.conversation_rounds WHERE room_id=$1::text::uuid
           AND status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL'))",
    )
    .bind(room.id)
    .fetch_one(&mut *work)
    .await?
    {
        work.rollback().await?;
        return Ok(Start::Declined);
    }
    let sequence: i32 = live.try_get("next_sequence")?;
    let topic: Option<String> = live.try_get("topic_id")?;
    let previous = query(
        "SELECT id::text,effective_objective FROM public.conversation_rounds WHERE voice_session_id=$1::text::uuid
           AND status IN ('INTERRUPTED','FAILED') AND resolved_by_round_id IS NULL
           AND effective_objective IS NOT NULL AND NOT effect_started ORDER BY sequence DESC LIMIT 1 FOR UPDATE",
    ).bind(session).fetch_optional(&mut *work).await?;
    let previous_id: Option<&str> = previous.as_ref().map(|row| row.try_get("id")).transpose()?;
    let pending: Option<&str> = previous
        .as_ref()
        .map(|row| row.try_get("effective_objective"))
        .transpose()?;
    let objective = match pending.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => format!("{text}\n{transcript}"),
        None => transcript.into(),
    };
    if objective.len() > MAX_TRANSCRIPT_BYTES {
        work.rollback().await?;
        return Ok(Start::Declined);
    }
    let id: String = query_scalar(
        "INSERT INTO public.conversation_rounds
           (id,room_id,voice_session_id,requester_user_id,topic_id,sequence,language,status,
            driver_code,effective_objective,source_round_id,response_only)
         VALUES (gen_random_uuid(),$1::text::uuid,$2::text::uuid,$3,$4::text::uuid,$5,$6,'FROZEN',
                 'internal',$7,$8::text::uuid,true) RETURNING id::text",
    )
    .bind(room.id)
    .bind(session)
    .bind(room.requester)
    .bind(&topic)
    .bind(sequence)
    .bind(language)
    .bind(objective)
    .bind(previous_id)
    .fetch_one(&mut *work)
    .await?;
    let lease =
        scheduler::claim_frozen(&mut work, &id, &format!("voice:{session}"), LEASE_SECONDS).await?;
    let Some(message) = journal::append(
        &mut work,
        room,
        journal::Utterance {
            session,
            round: &id,
            speech: journal::Speech::Input,
            sequence: 1,
            text: transcript,
            topic: topic.as_deref(),
            contact: None,
        },
    )
    .await?
    else {
        work.rollback().await?;
        return Ok(Start::Declined);
    };
    query(
        "INSERT INTO public.conversation_round_messages (round_id,message_id,role,sequence)
           VALUES ($1::text::uuid,$2::text::uuid,'input',1)",
    )
    .bind(&id)
    .bind(&message)
    .execute(&mut *work)
    .await?;
    query("UPDATE public.voice_sessions SET next_sequence=next_sequence+1,revision=revision+1,updated_at=clock_timestamp()
           WHERE id=$1::text::uuid").bind(session).execute(&mut *work).await?;
    if let Some(previous_id) = previous_id {
        query("UPDATE public.conversation_rounds SET resolved_by_round_id=$2::text::uuid WHERE id=$1::text::uuid")
            .bind(previous_id).bind(&id).execute(&mut *work).await?;
    }
    // The Chat timeline follows the committed input, not a transient STT chunk.
    crate::standalone_events::notify_message(&mut work, room.id, &id, &message, false).await?;
    work.commit().await?;
    Ok(Start::Started(VoiceRound {
        session: session.into(),
        room: room.id.into(),
        locator: room.external_id.into(),
        connection: room.connection,
        agent: room.agent,
        requester: room.requester,
        id,
        lease,
        topic,
    }))
}

async fn owns(tx: &mut Tx<'_>, round: &VoiceRound, live: bool) -> Result<bool, Error> {
    Ok(query_scalar::<_, bool>(
        "SELECT true FROM public.voice_sessions s JOIN public.conversation_rounds r ON r.voice_session_id=s.id
          WHERE s.id=$1::text::uuid AND s.messenger_room_id=$2::text::uuid AND s.requester_user_id=$3
            AND r.id=$4::text::uuid AND r.room_id=s.messenger_room_id AND r.requester_user_id=$3
            AND r.status IN ('CLAIMED','RUNNING') AND r.lease_token=$5::text::uuid
            AND r.lease_owner='voice:' || s.id::text
            AND (NOT $6 OR (r.lease_expires_at>clock_timestamp() AND r.control_action IS NULL
                            AND s.status='ACTIVE' AND s.deleted_at IS NULL))
          FOR UPDATE OF s,r",
    ).bind(&round.session).bind(&round.room).bind(round.requester).bind(&round.id).bind(&round.lease)
        .bind(live).fetch_optional(&mut **tx).await? == Some(true))
}

struct AudioAuthority;
struct AudioSecondaryAuthority;

impl ConversationAuthorizer for AudioAuthority {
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
        checkpoints: Option<&CheckpointReader>,
    ) -> Result<Option<bool>, Error> {
        ConversationAuthorization::native_access(tx, call, proof, catalog, checkpoints).await
    }
    async fn inspect(
        tx: &mut Tx<'_>,
        call: ConversationCall<'_>,
        lock: bool,
    ) -> Result<Result<ConversationProof, &'static str>, Error> {
        let ConversationSource::Round {
            id,
            audio: true,
            driver_code: "internal",
        } = call.source
        else {
            return Ok(Err("round_mode"));
        };
        let live = format!(
            "SELECT s.id::text AS session,s.requester_user_id AS requester FROM public.voice_sessions s
                JOIN public.conversation_rounds r ON r.voice_session_id=s.id AND r.room_id=s.messenger_room_id
                JOIN public.messenger_rooms m ON m.id=r.room_id
                JOIN public.connections c ON c.id=m.connection_id
             WHERE r.id=$1::text::uuid AND c.agent_id=$2 AND c.active AND m.deleted_at IS NULL
                AND s.status='ACTIVE' AND s.deleted_at IS NULL AND s.requester_user_id=r.requester_user_id
                AND r.lease_owner='voice:' || s.id::text AND r.response_only AND r.control_action IS NULL {}",
            if lock { "FOR SHARE OF s,m,c" } else { "" },
        );
        let Some(row) = query(&live)
            .bind(id)
            .bind(call.agent_id)
            .fetch_optional(&mut **tx)
            .await?
        else {
            return Ok(Err("voice_session_inactive"));
        };
        let mut proof = match ConversationAuthorization::inspect(tx, call, lock).await? {
            Ok(proof) => proof,
            Err(error) => return Ok(Err(error)),
        };
        if proof.requester != row.try_get::<Option<i32>, _>("requester")?
            || proof.requester.is_none()
        {
            return Ok(Err("voice_session_requester"));
        }
        proof.access["voice_session_id"] = json!(row.try_get::<&str, _>("session")?);
        Ok(Ok(proof))
    }
}

impl ConversationAuthorizer for AudioSecondaryAuthority {
    type CheckpointReader = CheckpointReader;
    fn checkpoint_reader(key: &str) -> Option<CheckpointReader> { AudioAuthority::checkpoint_reader(key) }
    fn waits_for_authorization(reader: &CheckpointReader, record: &str) -> Result<bool, &'static str> {
        AudioAuthority::waits_for_authorization(reader, record)
    }
    async fn native_access(tx: &mut Tx<'_>, call: ConversationCall<'_>, proof: &ConversationProof,
        catalog: &Value, checkpoints: Option<&CheckpointReader>) -> Result<Option<bool>, Error> {
        AudioAuthority::native_access(tx, call, proof, catalog, checkpoints).await
    }
    async fn inspect(tx: &mut Tx<'_>, call: ConversationCall<'_>, lock: bool)
        -> Result<Result<ConversationProof, &'static str>, Error> {
        let ConversationSource::Round { id, audio:true, driver_code:"internal" } = call.source
            else { return Ok(Err("round_mode")); };
        if call.request_limit != Some(2) || !call.model_loop { return Ok(Err("voice_secondary_budget")); }
        let row = query("SELECT voice_session_id::text AS session,requester_user_id AS requester
            FROM public.conversation_rounds WHERE id=$1::text::uuid AND voice_session_id IS NOT NULL AND requester_user_id IS NOT NULL")
            .bind(id).fetch_optional(&mut **tx).await?;
        let Some(row) = row else { return Ok(Err("voice_secondary_scope")); };
        let owner = wire::voice_failover::Owner { round:id, session:row.try_get("session")?, agent:call.agent_id,
            requester:row.try_get("requester")? };
        let Some(rejected) = wire::voice_failover::rejection(tx, owner).await?
            else { return Ok(Err("voice_primary_refusal_missing")); };
        if rejected.attempt != call.attempt_id || rejected.route.secondary_id != call.model_id
            || rejected.route.secondary_code != call.model_code {
            return Ok(Err("voice_secondary_model"));
        }
        // The attempt keeps its original primary binding. Admit the secondary
        // only through that same exact session, lease and contact authority.
        let primary = ConversationCall { model_id:rejected.route.primary_id, model_code:&rejected.route.primary_code, ..call };
        AudioAuthority::inspect(tx, primary, lock).await
    }
}

pub enum ProviderNext {
    Submit { request: Submission, secondary: bool },
    Receipt,
    NoReply,
}

/// A durable slot is never submitted again. Only the exact prior HTTP refusal
/// can make the not-yet-reserved secondary available on the owning lease.
pub async fn next_provider(
    tx: &mut Tx<'_>, round: &VoiceRound, encryption: &ParameterEncryption,
) -> Result<Result<ProviderNext, String>, Error> {
    if !owns(tx, round, true).await? { return Ok(Ok(ProviderNext::NoReply)); }
    match wire::voice_receipt(tx, &round.id, &round.session, round.agent, round.requester).await? {
        wire::Receipt::Absent => Ok(reserve(tx, round, encryption).await?.map(|request| {
            ProviderNext::Submit { request, secondary:false }
        })),
        wire::Receipt::Complete { .. } => Ok(Ok(ProviderNext::Receipt)),
        wire::Receipt::Running => Ok(Ok(ProviderNext::NoReply)),
        wire::Receipt::Unusable => {
            let owner = round.provider_owner();
            let Some(rejected) = wire::voice_failover::rejection(tx, owner).await?
                else { return Ok(Ok(ProviderNext::NoReply)); };
            if !wire::voice_failover::secondary_absent(tx, owner, &rejected).await? {
                return Ok(Ok(ProviderNext::NoReply));
            }
            let Some(selection) = wire::voice_profile::select(tx, round.agent, true, |secret| {
                encryption.decrypt_credential(secret).ok()
            }).await? else { return Ok(Ok(ProviderNext::NoReply)); };
            let slot = wire::Slot { round:&round.id, attempt:&rejected.attempt, agent:round.agent };
            let next = wire::reserve_voice_secondary::<AudioSecondaryAuthority>(tx, slot, selection, &rejected).await?;
            // A changed route, expired budget, quota or revoked authority is
            // local refusal. It must not disturb another round on the call.
            Ok(Ok(next.map_or(ProviderNext::NoReply, |request| ProviderNext::Submit { request, secondary:true })))
        }
    }
}

/// Reserve a single response using the real paid round permit. The effective
/// Conversation usage is the low text profile even for a Voice standard
/// effort. Do not select a personal model or a model of one's own.
async fn reserve(
    tx: &mut Tx<'_>,
    round: &VoiceRound,
    encryption: &ParameterEncryption,
) -> Result<Result<Submission, String>, Error> {
    if !owns(tx, round, true).await?
        || !matches!(
            wire::voice_receipt(tx, &round.id, &round.session, round.agent, round.requester)
                .await?,
            wire::Receipt::Absent
        )
    {
        return Ok(Err(
            "Voice inference has lost its lease or already owns a physical slot.".into(),
        ));
    }
    let config = query(
        "SELECT a.first_name,a.last_name,a.job_title,a.personality,a.job_description,
                r.language,r.effective_objective,r.sequence
           FROM public.conversation_rounds r JOIN public.messenger_rooms m ON m.id=r.room_id
           JOIN public.connections c ON c.id=m.connection_id JOIN public.agents a ON a.id=c.agent_id
          WHERE r.id=$1::text::uuid AND c.id=$2 AND a.id=$3 AND c.active AND m.deleted_at IS NULL
            AND a.deleted_at IS NULL AND a.agent_driver='internal' AND NOT r.effect_started
          FOR SHARE OF m,c,a",
    )
    .bind(&round.id)
    .bind(round.connection)
    .bind(round.agent)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(config) = config else {
        return Ok(Err("The Voice target changed.".into()));
    };
    let Some(selection) = wire::voice_profile::select(tx, round.agent, true, |secret| {
        encryption.decrypt_credential(secret).ok()
    }).await? else {
        return Ok(Err(
            "The selected Voice Conversation model has not been qualified.".into(),
        ));
    };
    let objective: String = config.try_get("effective_objective")?;
    let language: &str = config.try_get("language")?;
    let instructions = format!(
        concat!(
            "You are {} {}, speaking live with the human in this call. Answer naturally, briefly, in {} unless asked ",
            "for a different language. Speak plain text, without markup. This response cannot use tools, change ",
            "resources, or enqueue work.\nPosition: {}\nPersonality: {}\nJob description: {}"
        ),
        config.try_get::<&str, _>("first_name")?,
        config.try_get::<&str, _>("last_name")?,
        language,
        config
            .try_get::<Option<&str>, _>("job_title")?
            .unwrap_or_default(),
        config
            .try_get::<Option<&str>, _>("personality")?
            .unwrap_or_default(),
        config
            .try_get::<Option<&str>, _>("job_description")?
            .unwrap_or_default(),
    );
    let previous = query(
        "SELECT l.role,m.text FROM public.conversation_rounds r
           JOIN public.conversation_round_messages l ON l.round_id=r.id
           JOIN public.messenger_messages m ON m.id=l.message_id
          WHERE r.voice_session_id=$1::text::uuid AND r.sequence<$2 AND r.status='COMPLETED'
            AND r.room_id=$3::text::uuid AND r.requester_user_id=$4
            AND m.messenger_room_id=r.room_id AND m.connection_id=$5 AND m.platform='internal'
            AND m.deleted_at IS NULL AND m.attachments='[]'::jsonb
            AND ((l.role='input' AND m.direction='inbound' AND m.requester_user_id=$4)
              OR (l.role='output' AND m.direction='outbound' AND m.status='delivered'))
          ORDER BY r.sequence DESC,l.role DESC,l.sequence DESC LIMIT 20 FOR SHARE OF r,m",
    )
    .bind(&round.session)
    .bind(config.try_get::<i32, _>("sequence")?)
    .bind(&round.room)
    .bind(round.requester)
    .bind(round.connection)
    .fetch_all(&mut **tx)
    .await?;
    let mut history = vec![json!({"role":"system","content":instructions})];
    let mut bytes = instructions.len() + objective.len();
    for row in previous.iter().rev() {
        let text: &str = row.try_get("text")?;
        bytes += text.len();
        if bytes > MAX_TRANSCRIPT_BYTES {
            return Ok(Err(
                "Voice context exceeded its stable transport limit.".into()
            ));
        }
        history.push(json!({"role":if row.try_get::<&str, _>("role")? == "input" { "user" } else { "assistant" }, "content":text}));
    }
    history.push(json!({"role":"user","content":objective}));
    query("UPDATE public.conversation_rounds SET status='RUNNING' WHERE id=$1::text::uuid AND status='CLAIMED'")
        .bind(&round.id).execute(&mut **tx).await?;
    let (attempt, limit) = if selection.supports_http_failover() {
        let limit = query_scalar::<_, String>("SELECT btrim(value) FROM public.params
                     WHERE name='TASK_AGENT_MAX_REQUESTS' AND value IS NOT NULL FOR SHARE")
            .fetch_optional(&mut **tx).await?.and_then(|value| value.parse::<u64>().ok())
            .filter(|value| (1..=500).contains(value)).unwrap_or(1).min(2);
        (crate::turn_admission::bind_voice_failover_round(tx, &round.id, &round.lease,
            selection.model_id(), selection.model_code(), limit).await?, limit as i64)
    } else {
        (crate::turn_admission::bind_plain_round(tx, &round.id, &round.lease,
            selection.model_id(), selection.model_code()).await?, 1)
    };
    let Some(attempt) = attempt
    else {
        return Ok(Err("The Voice attempt has already been bound.".into()));
    };
    let slot = wire::Slot {
        round: &round.id,
        attempt: &attempt,
        agent: round.agent,
    };
    let submission = wire::reserve_voice::<AudioAuthority>(
        tx,
        slot,
        selection,
        Value::Array(history),
        &objective,
        &instructions,
        limit,
    )
    .await?;
    Ok(submission)
}

/// Pull speech input from the completed physical receipt after rechecking
/// the same lease. This does not publish an audible or delivered result.
pub async fn speech_text(tx: &mut Tx<'_>, round: &VoiceRound) -> Result<Option<String>, Error> {
    if !owns(tx, round, true).await? {
        return Ok(None);
    }
    let wire::Receipt::Complete {
        text, image: None, ..
    } = wire::voice_receipt(tx, &round.id, &round.session, round.agent, round.requester).await?
    else {
        return Ok(None);
    };
    Ok(Some(text))
}

/// Store the exact physical outcome even when the generation has just been
/// stopped. A stale round cannot use it to start speech or send a new call.
pub async fn record_call(
    tx: &mut Tx<'_>,
    settings: &Settings,
    round: &VoiceRound,
    receipt: Completed,
    secondary: bool,
) -> Result<(), String> {
    if secondary {
        return wire::voice_failover::record_secondary(tx, settings, round.provider_owner(), receipt).await;
    }
    let existing = wire::voice_receipt(tx, &round.id, &round.session, round.agent, round.requester)
        .await
        .map_err(|error| settings.diagnostic(&error))?;
    if !matches!(existing, wire::Receipt::Running) {
        return Err("The physical Voice receipt no longer belongs to this turn.".into());
    }
    wire::record(tx, settings, &round.id, receipt).await
}

pub async fn renew(tx: &mut Tx<'_>, round: &VoiceRound) -> Result<bool, Error> {
    if !owns(tx, round, true).await? {
        return Ok(false);
    }
    Ok(
        scheduler::renew_round(tx, &round.id, &round.lease, LEASE_SECONDS).await?["state"]
            == "running",
    )
}

/// Publish only a real, finished receipt to exactly the live owning lease,
/// after the media producer submitted the last frame for this generation.
pub async fn deliver(tx: &mut Tx<'_>, round: &VoiceRound) -> Result<Option<String>, Error> {
    if !owns(tx, round, true).await? {
        return Ok(None);
    }
    let wire::Receipt::Complete {
        text,
        image: None,
        usage,
        cost,
        prompt,
        instructions,
    } = wire::voice_receipt(tx, &round.id, &round.session, round.agent, round.requester).await?
    else {
        return Ok(None);
    };
    let Some(message) = journal::append(
        tx,
        &round.room(),
        journal::Utterance {
            session: &round.session,
            round: &round.id,
            speech: journal::Speech::Output { response: 1 },
            sequence: 1,
            text: &text,
            topic: round.topic.as_deref(),
            contact: None,
        },
    )
    .await?
    else {
        return Ok(None);
    };
    query("INSERT INTO public.conversation_round_messages (round_id,message_id,role,response_sequence,sequence)
           VALUES ($1::text::uuid,$2::text::uuid,'output',1,1)")
        .bind(&round.id).bind(&message).execute(&mut **tx).await?;
    let result = AIResult::confirmed_text(
        &text, &prompt, &instructions, cost, usage, &[],
        json!({"run_id":round.id,"conversation_round_id":round.id,"driver_code":"internal","agent_id":round.agent}),
    );
    let result = serde_json::to_value(result).map_err(|error| Error::Encode(Box::new(error)))?;
    query("UPDATE public.conversation_rounds SET execution_result=$2,first_text_at=clock_timestamp()
           WHERE id=$1::text::uuid")
        .bind(&round.id).bind(result).execute(&mut **tx).await?;
    scheduler::close_attempt(tx, &round.id, "SUCCESS", None).await?;
    scheduler::finish_round(
        tx,
        &round.id,
        "COMPLETED",
        scheduler::Finish {
            clear_checkpoint: true,
            ..Default::default()
        },
    )
    .await?;
    scheduler::consume_inputs(tx, &round.id).await?;
    // Only the acknowledged media generation reaches this committed output.
    crate::standalone_events::notify_message(tx, &round.room, &round.id, &message, true).await?;
    Ok(Some(text))
}

/// The caller must settle any admitted physical call first. A local
/// interruption can be acknowledged without permitting later speech.
pub async fn stop(tx: &mut Tx<'_>, round: &VoiceRound, interrupted: bool) -> Result<(), Error> {
    if !owns(tx, round, false).await? {
        return Ok(());
    }
    if matches!(
        wire::voice_receipt(tx, &round.id, &round.session, round.agent, round.requester).await?,
        wire::Receipt::Running
    ) {
        return Err(Error::Protocol(
            "the Voice provider call has not settled".into(),
        ));
    }
    let state = if interrupted { "INTERRUPTED" } else { "FAILED" };
    scheduler::close_attempt(
        tx,
        &round.id,
        if interrupted { "INTERRUPTED" } else { "ERROR" },
        None,
    )
    .await?;
    scheduler::finish_round(
        tx,
        &round.id,
        state,
        scheduler::Finish {
            interrupted,
            ..Default::default()
        },
    )
    .await
}
