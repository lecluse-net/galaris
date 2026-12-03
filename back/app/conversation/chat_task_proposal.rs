//! Freeze the sole supported native Chat Task proposal before any provider or
//! Task effect. The surrounding Chat journal transaction owns the commit.

use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_messenger::{
    standalone_room_read::native_chat_globally_enabled, standalone_room_write::Target,
};
use galaris_params::ParameterEncryption;
use galaris_services::{
    function_policy::{Account, State, committed},
    private_file_create_authorization::FingerprintKey,
};
use galaris_task::recent_read::uuid;
use serde_json::{Value, json};

use super::chat_approved_task::{CAPABILITY, PROFILE, ModelOrigin, Proposal, arguments, configuration, literal, modeled_arguments};

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug, Eq, PartialEq)]
pub enum Admission {
    NotLiteral,
    Admitted,
    Unsupported,
    Busy,
}

pub fn is_task_intent(text: &str) -> bool {
    literal(text).is_some()
}

/// The message must already be admitted to the supplied locked target in this
/// transaction. The role is from the authenticated browser session, not the
/// composer, and is verified against the current owner and live grants.
pub async fn admit(
    tx: &mut Tx<'_>,
    _settings: &Settings,
    target: &Target,
    round: &str,
    input: &str,
    role: i32,
) -> Result<Admission, Error> {
    let source = probe_input(tx, input).await?;
    if !source.as_deref().is_some_and(is_task_intent) {
        return Ok(Admission::NotLiteral);
    }
    let Some(master) = std::env::var("ENCRYPTION_MASTER_KEY")
        .ok()
        .filter(|master| {
            !master.is_empty()
                && (std::env::var("APP_ENV").as_deref() == Ok("dev")
                    || master.trim().chars().count() >= 32)
        })
    else {
        return Ok(Admission::Unsupported);
    };
    let (Ok(encryption), Some(key)) = (
        ParameterEncryption::new(&master),
        FingerprintKey::from_master(&master),
    ) else {
        return Ok(Admission::Unsupported);
    };
    admit_literal(tx, target, round, input, role, &encryption, &key).await
}

async fn probe_input(tx: &mut Tx<'_>, input: &str) -> Result<Option<String>, Error> {
    if uuid(input).as_deref() != Some(input) {
        return Ok(None);
    }
    query_scalar(
        "SELECT text FROM public.messenger_messages
        WHERE id=$1::text::uuid AND octet_length(text)<=2000",
    )
    .bind(input)
    .fetch_optional(&mut **tx)
    .await
}

pub(super) struct Input {
    pub(super) id: String,
    pub(super) remote: String,
    pub(super) source: String,
}

/// Shared with settlement. In particular LIMIT 2 counts *all* linked inputs,
/// including invalid ones, rather than filtering them before deciding uniqueness.
pub(super) async fn verified_input(
    tx: &mut Tx<'_>,
    round: &str,
    target: &Target,
) -> Result<Option<Input>, Error> {
    let inputs = query(
        "SELECT m.id::text, m.remote_message_id, CASE WHEN m.requester_user_id=$4
                     AND m.sender_messenger_user_id=$5::text::uuid AND m.user_id=$6
                     AND m.status='admitted' AND m.direction='inbound' AND m.platform='internal'
                     AND m.messenger_room_id=$7::text::uuid AND m.connection_id=$2 AND m.service_id=$3
                     AND m.attachments='[]'::jsonb AND m.deleted_at IS NULL AND m.reply_to IS NULL
                     AND NOT EXISTS(SELECT FROM public.messenger_message_files f WHERE f.message_id=m.id)
                     AND NOT m.metadata ?| ARRAY['displayed_document_uri','document_focus','repository_context',
                       'process_editor_context','chat_editor_tool_surface','chat_desktop_screen_source',
                       'task_requested','task_reasoning_effort','resource_uris']
                     AND m.metadata->'chat_expected_deep' IS DISTINCT FROM 'true'::jsonb
                     AND NOT EXISTS(SELECT FROM public.messenger_messages later
                         WHERE later.messenger_room_id=m.messenger_room_id AND later.direction='inbound'
                           AND later.deleted_at IS NULL AND later.status='admitted'
                           AND later.journal_position>m.journal_position)
                     AND octet_length(m.text)<=2000 THEN m.text END AS exact
           FROM public.conversation_round_messages l
           JOIN public.messenger_messages m ON m.id=l.message_id
          WHERE l.round_id=$1::text::uuid AND l.role='input'
          LIMIT 2 FOR SHARE OF l,m",
    ).bind(round).bind(target.connection).bind(target.service).bind(target.requester)
        .bind(&target.human_id).bind(&target.human_external).bind(&target.room)
        .fetch_all(&mut **tx).await?;
    let [row] = inputs.as_slice() else {
        return Ok(None);
    };
    let Some(source) = row.try_get::<Option<String>, _>("exact")? else {
        return Ok(None);
    };
    Ok(Some(Input {
        id: row.try_get("id")?,
        remote: row.try_get("remote_message_id")?,
        source,
    }))
}

pub(super) enum AccountState {
    Unavailable,
    Busy,
    Bound {
        service: i32,
        connection: i32,
        configuration: Value,
        policy_source: &'static str,
    },
}

pub(super) fn account_witness(configuration: &Value, policy_source: &str) -> [u8;32] {
    use sha2::{Digest,Sha256};
    Sha256::digest(json!([configuration,policy_source]).to_string()).into()
}

pub(super) async fn task_account(tx: &mut Tx<'_>, agent: i32) -> Result<AccountState, Error> {
    let Some(service): Option<i32> =
        query_scalar("SELECT id FROM public.services WHERE code='task'")
            .fetch_optional(&mut **tx)
            .await?
    else {
        return Ok(AccountState::Unavailable);
    };
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(147,$1)")
        .bind(service)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(AccountState::Busy);
    }
    let Some(account) = query(
        "SELECT c.id, to_jsonb(s) - ARRAY['created_at','updated_at'] AS configuration
           FROM public.connections c JOIN public.services s ON s.id=c.service_id
          WHERE c.agent_id=$1 AND c.service_id=$2 AND s.code='task' AND c.active
            AND s.conversation_tools->'native' ? 'task_run'
            AND NOT EXISTS(SELECT FROM public.connections other WHERE other.agent_id=c.agent_id
                           AND other.service_id=c.service_id AND other.active AND other.id<>c.id)
            AND NOT EXISTS(SELECT FROM public.connection_params p WHERE p.connection_id=c.id)
            AND NOT EXISTS(SELECT FROM public.connection_oauth o WHERE o.connection_id=c.id)
          FOR SHARE OF c,s",
    )
    .bind(agent)
    .bind(service)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(AccountState::Unavailable);
    };
    let connection: i32 = account.try_get("id")?;
    let Some(policy) = committed(
        tx,
        Account {
            agent,
            service,
            connection,
        },
        CAPABILITY,
        "tool",
        State::Ask,
    )
    .await?
    .filter(|policy| policy.state == State::Ask) else {
        return Ok(AccountState::Unavailable);
    };
    Ok(AccountState::Bound {
        service,
        connection,
        configuration: account.try_get("configuration")?,
        policy_source: policy.source.label(),
    })
}

pub(super) fn operation_key(
    key: &FingerprintKey,
    agent: i32,
    context: &str,
    callback: &str,
    connection: i32,
) -> Result<String, Error> {
    key.fingerprint_json(&json!([
        agent, "internal", context, callback, "mcp", "tool", CAPABILITY, connection
    ]))
}

async fn admit_literal(
    tx: &mut Tx<'_>,
    target: &Target,
    round: &str,
    input: &str,
    role: i32,
    encryption: &ParameterEncryption,
    key: &FingerprintKey,
) -> Result<Admission, Error> {
    if !target.active
        || uuid(round).as_deref() != Some(round)
        || uuid(input).as_deref() != Some(input)
        || !native_chat_globally_enabled(tx).await?
    {
        return Ok(Admission::Unsupported);
    }
    let actor = target.requester;
    for privilege in ["CHAT_ACCESS", "CHAT_SEND", "PERMISSION_DECIDE"] {
        if !lock_effective_privilege(tx, actor, Some(role), privilege).await? {
            return Ok(Admission::Unsupported);
        }
    }
    // Serialize the same responsible user's request quota across rooms. Intake
    // already holds room/role locks, so do not wait on another owner's order.
    if query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id=$1 AND is_active
        FOR NO KEY UPDATE SKIP LOCKED",
    )
    .bind(actor)
    .fetch_optional(&mut **tx)
    .await?
    .is_none()
    {
        return Ok(Admission::Busy);
    }
    let Some(version): Option<i32> = query_scalar(
        "SELECT g.authorization_version
           FROM public.conversation_rounds r
           JOIN public.agents g ON g.id=$4 AND g.user_id=$3 AND g.deleted_at IS NULL
                AND g.agent_driver='internal'
          WHERE r.id=$1::text::uuid AND r.room_id=$2::text::uuid AND r.requester_user_id=$3
            AND r.topic_id IS NOT DISTINCT FROM $5::text::uuid
            AND r.status='FROZEN' AND r.attempt_count=0 AND r.encrypted_checkpoint IS NULL
            AND r.driver_code='internal' AND r.voice_session_id IS NULL
            AND r.delivery_state='PENDING' AND NOT r.response_only AND NOT r.effect_started
            AND r.effect_started_at IS NULL AND r.execution_result IS NULL AND r.finished_at IS NULL
            AND r.first_text_at IS NULL AND r.first_audio_at IS NULL AND r.interrupted_at IS NULL
            AND NOT r.contact_authorization_pending AND r.contact_permission_key IS NULL
            AND r.control_action IS NULL AND r.process_launch_admission IS NULL AND r.process_preparations IS NULL
            AND r.source_round_id IS NULL AND r.resolved_by_round_id IS NULL
            AND r.lease_token IS NULL AND r.lease_owner IS NULL AND r.lease_expires_at IS NULL
            AND NOT EXISTS(SELECT FROM public.deep_room_modes d WHERE d.room_id=r.room_id AND d.enabled)
            AND NOT EXISTS(SELECT FROM public.deep_sessions d WHERE d.room_id=r.room_id AND d.closed_at IS NULL)
            AND NOT EXISTS(SELECT FROM public.conversation_round_attempts a WHERE a.round_id=r.id)
            AND NOT EXISTS(SELECT FROM public.conversation_task_links t WHERE t.round_id=r.id)
            AND NOT EXISTS(SELECT FROM public.conversation_round_messages m WHERE m.round_id=r.id AND m.role<>'input')
            AND NOT EXISTS(SELECT FROM public.conversation_rounds other
                WHERE other.room_id=r.room_id AND other.id<>r.id AND other.voice_session_id IS NULL
                AND other.status IN ('CLAIMED','RUNNING','WAITING_APPROVAL','PAUSED'))
          FOR NO KEY UPDATE OF r FOR SHARE OF g",
    ).bind(round).bind(&target.room).bind(actor).bind(target.agent).bind(target.room_topic.as_deref())
        .fetch_optional(&mut **tx).await? else { return Ok(Admission::Unsupported) };
    let Some(origin) = verified_input(tx, round, target)
        .await?
        .filter(|origin| origin.id == input)
    else {
        return Ok(Admission::Unsupported);
    };
    let Some((label, objective)) = literal(&origin.source) else {
        return Ok(Admission::Unsupported);
    };
    let label = label.to_owned();
    let (service, connection, account, policy_source) = match task_account(tx, target.agent).await?
    {
        AccountState::Unavailable => return Ok(Admission::Unsupported),
        AccountState::Busy => return Ok(Admission::Busy),
        AccountState::Bound {
            service,
            connection,
            configuration,
            policy_source,
        } => (service, connection, configuration, policy_source),
    };
    stage(tx, target, round, role, encryption, key, Draft {
        origin, version, service, connection, account, policy_source,
        label, objective, proof: None,
    }, None).await
}

/// A model worker passes only a closed, ledger-backed proposal. The existing
/// review/settlement owner will verify the same immutable ledger row again.
pub(super) async fn admit_modeled(
    tx: &mut Tx<'_>, target: &Target, round: &str, lease: &str, role: i32,
    scope: (i32,i32,[u8;32],i32), model: (i32,[u8;32]), receipt: &galaris_llm::standalone_conversation::tool::TaskProposal,
    encryption: &ParameterEncryption, key: &FingerprintKey,
) -> Result<Admission, Error> {
    let Some((label, objective)) = modeled_arguments(&receipt.request.arguments) else {
        return Ok(Admission::Unsupported);
    };
    let actor = target.requester;
    if query_scalar::<_, i32>("SELECT id FROM public.users WHERE id=$1 AND is_active FOR NO KEY UPDATE SKIP LOCKED")
        .bind(actor).fetch_optional(&mut **tx).await?.is_none()
    { return Ok(Admission::Busy); }
    let Some(version) = query_scalar::<_, i32>(
        "SELECT g.authorization_version FROM public.conversation_rounds r
         JOIN public.agents g ON g.id=$4 AND g.user_id=$3 AND g.deleted_at IS NULL AND g.agent_driver='internal'
         WHERE r.id=$1::text::uuid AND r.room_id=$2::text::uuid AND r.requester_user_id=$3
           AND r.topic_id IS NOT DISTINCT FROM $5::text::uuid AND r.status='RUNNING'
           AND r.lease_token=$6::text::uuid AND r.lease_expires_at>clock_timestamp()
           AND r.encrypted_checkpoint IS NULL AND r.delivery_state='PENDING' AND NOT r.effect_started
           AND r.effect_started_at IS NULL AND r.finished_at IS NULL AND r.first_text_at IS NULL
           AND NOT EXISTS(SELECT FROM public.conversation_task_links t WHERE t.round_id=r.id)
         FOR NO KEY UPDATE OF r FOR SHARE OF g",
    ).bind(round).bind(&target.room).bind(actor).bind(target.agent).bind(target.room_topic.as_deref())
        .bind(lease).fetch_optional(&mut **tx).await?.filter(|version| *version == scope.3)
    else { return Ok(Admission::Unsupported); };
    let Some(origin) = verified_input(tx, round, target).await? else { return Ok(Admission::Unsupported); };
    let (service, connection, account, policy_source) = match task_account(tx, target.agent).await? {
        AccountState::Bound { service, connection, configuration, policy_source }
            if service == scope.0 && connection == scope.1 && account_witness(&configuration, policy_source) == scope.2 =>
            (service, connection, configuration, policy_source),
        AccountState::Busy => return Ok(Admission::Busy),
        _ => return Ok(Admission::Unsupported),
    };
    stage(tx, target, round, role, encryption, key, Draft {
        origin, version, service, connection, account, policy_source, label, objective,
        proof: Some(ModelOrigin { model_id: model.0, model_witness: model.1,
            receipt_witness: ModelOrigin::receipt_witness(receipt)? }),
    }, Some(lease)).await
}

struct Draft {
    origin: Input,
    version: i32,
    service: i32,
    connection: i32,
    account: Value,
    policy_source: &'static str,
    label: String,
    objective: String,
    proof: Option<ModelOrigin>,
}

async fn stage(
    tx: &mut Tx<'_>, target: &Target, round: &str, role: i32, encryption: &ParameterEncryption,
    key: &FingerprintKey, draft: Draft, lease: Option<&str>,
) -> Result<Admission, Error> {
    let Draft { origin, version, service, connection, account, policy_source, label, objective, proof } = draft;
    let actor = target.requester;
    let context = format!("round:{round}");
    let clean: bool = query_scalar("SELECT NOT EXISTS(SELECT FROM public.service_action_authorizations
            WHERE context_key=$3) AND count(*) FILTER (WHERE agent_id=$1)<50
            AND count(*) FILTER (WHERE approver_user_id=$2)<200
          FROM public.service_action_authorizations
          WHERE (agent_id=$1 OR approver_user_id=$2) AND status IN ('pending','approved','executing','outcome_unknown')")
        .bind(target.agent).bind(actor).bind(&context).fetch_one(&mut **tx).await?;
    if !clean {
        return Ok(Admission::Unsupported);
    }
    let identities =
        query("SELECT gen_random_uuid()::text AS request, gen_random_uuid()::text AS callback")
            .fetch_one(&mut **tx)
            .await?;
    let request: String = identities.try_get("request")?;
    let callback: String = identities.try_get("callback")?;
    let operation = operation_key(key, target.agent, &context, &callback, connection)?;
    let args = arguments(&label, &objective);
    let fingerprint = key.fingerprint_json(&args)?;
    let snapshot = key.fingerprint_json(&configuration(
        account,
        round,
        &target.room,
        &origin.id,
        &origin.source,
        actor,
        role,
        proof.as_ref(),
    ))?;
    let proposal = Proposal {
        profile: PROFILE.to_owned(),
        request,
        input: origin.id,
        callback,
        role,
        modeled: proof,
    };
    let checkpoint = json!({
        "driver_code": "internal", "runtime_run_id": round, "status": "waiting_for_authorization",
        "data": { "version": 5, "standalone_task_creation": proposal },
    });
    let sealed_arguments = seal(encryption, &args)?;
    let sealed_checkpoint = seal(encryption, &checkpoint)?;
    // The existing Service review endpoint owns the decision. Do not schedule
    // an inline question until the native interaction handler can consume it.
    query("INSERT INTO public.service_action_authorizations
            (id,operation_key,agent_id,approver_user_id,service_id,connection_id,source,capability_kind,
             capability_name,policy_name,runtime,context_key,fingerprint,configuration_fingerprint,
             mode,policy_source,policy_version,preview,encrypted_arguments,status)
           VALUES($1::text::uuid,$2,$3,$4,$5,$6,'mcp','tool',$7,$8,'internal',$9,$10,$11,
                  'ask',$12,$13,$14,$15,'pending')")
        .bind(&proposal.request).bind(operation).bind(target.agent).bind(actor).bind(service).bind(connection)
        .bind(CAPABILITY).bind(PROFILE).bind(context).bind(fingerprint).bind(snapshot)
        .bind(policy_source).bind(version).bind(label).bind(sealed_arguments)
        .execute(&mut **tx).await?;
    let updated = if let Some(lease) = lease {
        crate::scheduler_storage::close_attempt(tx, round, "SUCCESS", None).await?;
        query("UPDATE public.conversation_rounds SET status='WAITING_APPROVAL',encrypted_checkpoint=$2,
                    lease_token=NULL,lease_owner=NULL,lease_expires_at=NULL
               WHERE id=$1::text::uuid AND status='RUNNING' AND lease_token=$3::text::uuid
                 AND lease_expires_at>clock_timestamp() AND encrypted_checkpoint IS NULL")
            .bind(round).bind(sealed_checkpoint).bind(lease).execute(&mut **tx).await?
    } else {
        query("UPDATE public.conversation_rounds SET status='WAITING_APPROVAL',encrypted_checkpoint=$2
               WHERE id=$1::text::uuid AND status='FROZEN' AND encrypted_checkpoint IS NULL")
            .bind(round).bind(sealed_checkpoint).execute(&mut **tx).await?
    };
    if updated.rows_affected() != 1 {
        return Err(Error::Protocol(
            "Native Chat Task proposal lost its locked round".into(),
        ));
    }
    Ok(Admission::Admitted)
}

fn seal(encryption: &ParameterEncryption, value: &Value) -> Result<String, Error> {
    let serialized = serde_json::to_vec(value)
        .map_err(|_| Error::Protocol("Invalid native Chat Task proposal".into()))?;
    Ok(encryption.fernet().encrypt(&serialized))
}

#[cfg(test)]
#[path = "chat_task_proposal_tests.rs"]
mod tests;
