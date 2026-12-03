//! One narrowly scoped native effect, not an HTTP admission surface. A future
//! Chat worker must record its authenticated proposal before requesting Ask.
//! A historical/checkpoint-less authorization is never a native permit.

use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Acquire, Error, PgConnection, PgRow, Postgres, Row, Transaction, query};
use galaris_llm::standalone_conversation::{self as wire, tool as provider};
use galaris_messenger::{
    standalone_room_read::native_chat_globally_enabled,
    standalone_room_write::{Target, lock_target},
};
use galaris_params::ParameterEncryption;
use galaris_services::private_file_create_authorization::FingerprintKey;
use galaris_task::{
    chat_root_creation::{Root, insert_authorized},
    recent_read::uuid,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::chat_task_proposal::{AccountState, Input, operation_key, task_account, verified_input};

pub(super) const PROFILE: &str = "standalone-chat-task-approval/v1";
pub(super) const CAPABILITY: &str = "task_run";
const MAX_SNAPSHOT: usize = 16_384;
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub(super) profile: String,
    pub(super) request: String,
    pub(super) input: String,
    pub(super) callback: String,
    pub(super) role: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) modeled: Option<ModelOrigin>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelOrigin {
    pub(super) model_id: i32,
    pub(super) model_witness: [u8;32],
    pub(super) receipt_witness: [u8;32],
}

impl ModelOrigin {
    pub(super) fn receipt_witness(receipt: &provider::TaskProposal) -> Result<[u8;32], Error> {
        use sha2::{Digest, Sha256};
        Ok(Sha256::digest(serde_json::to_vec(receipt).map_err(|_| integrity())?).into())
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub task_id: String,
    round: String,
    input: String,
    operation: String,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ResultState {
    Unavailable,
    Busy,
    Settled(Receipt),
    Replayed(Receipt),
}

#[derive(Debug, Eq, PartialEq)]
pub enum ReviewStatus {
    Pending,
    Approved,
    Denied,
    Expired,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Review {
    pub request: String,
    pub round: String,
    pub room: String,
    pub input: String,
    pub approver_user_id: i32,
    pub role: i32,
    pub agent: i32,
    pub service: i32,
    pub connection: i32,
    pub label: String,
    pub objective: String,
    pub status: ReviewStatus,
    _proof: (),
}

#[derive(Debug, Eq, PartialEq)]
pub enum ReviewCheck {
    NotOwned,
    Invalid,
    Busy,
    Verified(Review),
}

/// Read-only checkpoint identity. Neither this hint nor the public SQL routing
/// marker proves a live permit. Call the locked verifier before any effect.
pub(super) struct CheckpointIdentity {
    pub(super) round: String,
    pub(super) room: String,
    pub(super) actor: i32,
    pub(super) input: String,
    pub(super) request: String,
    pub(super) role: i32,
    callback: String,
    pub(super) modeled: Option<ModelOrigin>,
}

pub(super) fn checkpoint_identity(
    encryption: &ParameterEncryption,
    round: &str,
    room: &str,
    actor: i32,
    sealed: &str,
) -> Option<CheckpointIdentity> {
    let checkpoint: Value = unseal(encryption, sealed)?;
    if checkpoint["driver_code"] != "internal"
        || checkpoint["runtime_run_id"] != round
        || checkpoint["status"] != "waiting_for_authorization"
    {
        return None;
    }
    let proposal: Proposal =
        serde_json::from_value(checkpoint["data"]["standalone_task_creation"].clone()).ok()?;
    let exact = |value: &str| uuid(value).as_deref() == Some(value);
    if proposal.profile != PROFILE
        || !exact(round)
        || !exact(room)
        || !exact(&proposal.request)
        || !exact(&proposal.input)
        || !exact(&proposal.callback)
        || actor <= 0
        || proposal.role <= 0
        || proposal.modeled.as_ref().is_some_and(|origin| origin.model_id <= 0)
    {
        return None;
    }
    Some(CheckpointIdentity {
        round: round.to_owned(),
        room: room.to_owned(),
        actor,
        input: proposal.input,
        request: proposal.request,
        role: proposal.role,
        callback: proposal.callback,
        modeled: proposal.modeled,
    })
}

fn unseal<T: DeserializeOwned>(encryption: &ParameterEncryption, value: &str) -> Option<T> {
    if value.len() > MAX_SNAPSHOT {
        return None;
    }
    let bytes = encryption.fernet().decrypt(value).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn paragraph(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!("<p>{escaped}</p>")
}

pub(super) fn literal(input: &str) -> Option<(&str, String)> {
    let (prefix, demand) = input.split_once(':')?;
    if input.len() > 2_000
        || input.contains(['@', '<', '>', '&'])
        || input.contains("://")
        || input.chars().any(char::is_control)
    {
        return None;
    }
    if !prefix.eq_ignore_ascii_case("create a task") && prefix.to_lowercase() != "crée une tâche "
    {
        return None;
    }
    let demand = demand.strip_prefix(' ')?;
    if demand.trim() != demand
        || demand.is_empty()
        || demand.chars().count() > 120
        || demand.split_whitespace().collect::<Vec<_>>().join(" ") != demand
    {
        return None;
    }
    Some((demand, paragraph(demand)))
}

pub(super) fn arguments(label: &str, objective: &str) -> Value {
    json!({"label": label, "objective": objective})
}

/// A bounded subset of the native CREATE_NEW tool. Arbitrary rich-text,
/// resource references, mode overrides and other extra fields are not ports
/// to the approved local Task and cannot be smuggled in the model's arguments.
pub(super) fn modeled_arguments(value: &Value) -> Option<(String, String)> {
    let clean = |text: &str, max| !text.is_empty() && text.trim() == text
        && text.chars().count() <= max && !text.contains(['@', '<', '>', '&'])
        && !text.contains("://") && !text.chars().any(char::is_control);
    let object = value.as_object()?;
    if object.len() != 2 { return None; }
    let label = object.get("label")?.as_str()?;
    let objective = object.get("objective")?.as_str()?;
    let paragraph = objective.strip_prefix("<p>")?.strip_suffix("</p>")?;
    (clean(label, 120) && clean(paragraph, 2000)).then(|| (label.to_owned(), objective.to_owned()))
}

pub(super) fn configuration(
    account: Value,
    round: &str,
    room: &str,
    input: &str,
    source: &str,
    actor: i32,
    role: i32,
    modeled: Option<&ModelOrigin>,
) -> Value {
    let mut snapshot = json!({"profile": PROFILE, "account": account, "context_snapshot": {
        "round": round, "room": room, "input": input, "source": source, "actor": actor, "role": role
    }, "runtime_grant": null});
    if let Some(origin) = modeled { snapshot["model_proposal"] = json!(origin); }
    snapshot
}

fn integrity() -> Error {
    Error::Protocol("Native Chat Task settlement lost its exact proof".into())
}

/// Open the atomic, idempotent settlement for an exact site-generated Ask.
/// Only the opaque authorization ID is accepted, not arguments or identities
/// from the caller. PostgreSQL owns all effects and the after-commit wake-up.
pub async fn execute(
    db: &mut PgConnection,
    encryption: &ParameterEncryption,
    key: &FingerprintKey,
    request: &str,
) -> Result<ResultState, Error> {
    let Some(request) = uuid(request) else {
        return Ok(ResultState::Unavailable);
    };
    let mut tx = db.begin().await?;
    let state = execute_locked(&mut tx, encryption, key, &request).await?;
    match state {
        ResultState::Settled(_) => tx.commit().await?,
        _ => tx.rollback().await?,
    }
    Ok(state)
}

struct Prepared {
    identity: CheckpointIdentity,
    target: Target,
    service: i32,
    connection: i32,
    locked: PgRow,
    input: Input,
    label: String,
    objective: String,
    arguments: Value,
    approval: PgRow,
    operation: String,
}

enum Gate {
    NotOwned,
    Invalid,
    Busy,
    Verified(Box<Prepared>),
}

async fn prepare(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    key: &FingerprintKey,
    request: &str,
) -> Result<Gate, Error> {
    macro_rules! deny {
        () => {
            return Ok(Gate::Invalid)
        };
    }
    let Some(request) = uuid(request) else {
        return Ok(Gate::NotOwned);
    };
    // Locate the authenticating checkpoint before taking the consent lock.
    // Re-read and compare all consent identity under its lock below.
    let Some(origin) = query(
        "SELECT r.id::text, r.room_id::text, r.requester_user_id, r.encrypted_checkpoint
         FROM public.service_action_authorizations a
         LEFT JOIN public.conversation_rounds r ON a.context_key='round:'||r.id::text
                                               AND r.requester_user_id=a.approver_user_id
         WHERE a.id=$1::text::uuid AND a.policy_name=$2",
    )
    .bind(&request)
    .bind(PROFILE)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Gate::NotOwned);
    };
    let (Some(round), Some(room), Some(actor)): (Option<String>, Option<String>, Option<i32>) = (
        origin.try_get("id")?,
        origin.try_get("room_id")?,
        origin.try_get("requester_user_id")?,
    ) else {
        deny!()
    };
    let Some(sealed): Option<String> = origin.try_get("encrypted_checkpoint")? else {
        deny!()
    };
    let Some(identity) = checkpoint_identity(encryption, &round, &room, actor, &sealed)
        .filter(|value| value.request == request)
    else {
        deny!()
    };
    for privilege in ["CHAT_ACCESS", "CHAT_SEND", "PERMISSION_DECIDE"] {
        if !lock_effective_privilege(tx, actor, Some(identity.role), privilege).await? {
            deny!()
        }
    }
    if !native_chat_globally_enabled(tx).await? {
        deny!()
    }
    let Some(target) = lock_target(tx, actor, &room).await?.filter(|t| t.active) else {
        deny!()
    };
    let Some(locked) = query(
        "SELECT r.topic_id::text AS topic, r.contact_memory_item_id::text AS contact,
                r.language, r.effect_started, g.authorization_version,g.profile_id
           FROM public.conversation_rounds r
           JOIN public.agents g ON g.id=$5 AND g.user_id=$3 AND g.deleted_at IS NULL
                AND g.agent_driver='internal'
          WHERE r.id=$1::text::uuid AND r.room_id=$2::text::uuid AND r.requester_user_id=$3
            AND r.encrypted_checkpoint=$4 AND r.status='WAITING_APPROVAL'
            AND r.topic_id IS NOT DISTINCT FROM $6::text::uuid
            AND r.driver_code='internal' AND r.voice_session_id IS NULL
            AND r.delivery_state='PENDING' AND NOT r.response_only
            AND NOT r.contact_authorization_pending AND r.contact_permission_key IS NULL
            AND r.control_action IS NULL AND r.process_launch_admission IS NULL AND r.process_preparations IS NULL
            AND r.lease_token IS NULL AND r.lease_owner IS NULL AND r.lease_expires_at IS NULL
            AND NOT EXISTS(SELECT FROM public.deep_room_modes d WHERE d.room_id=r.room_id AND d.enabled)
            AND NOT EXISTS(SELECT FROM public.deep_sessions d WHERE d.room_id=r.room_id AND d.closed_at IS NULL)
          FOR NO KEY UPDATE OF r FOR SHARE OF g",
    ).bind(&round).bind(&room).bind(actor).bind(&sealed).bind(target.agent).bind(target.room_topic.as_deref())
        .fetch_optional(&mut **tx).await? else { deny!() };
    let Some(input) = verified_input(tx, &round, &target)
        .await?
        .filter(|input| input.id == identity.input)
    else {
        deny!()
    };
    let (label, objective) = if let Some(origin) = &identity.modeled {
        let Some(model) = wire::model(tx, locked.try_get("profile_id")?, true).await?
            .filter(|model| model.id == origin.model_id && provider::model_witness(model) == origin.model_witness)
        else { deny!() };
        if provider::task_has_foreign_calls(tx, &round).await? { deny!() }
        let provider::Receipt::Task(receipt, _) = provider::receipt(tx, &round, target.agent, actor, model.id,
            provider::Stage::TaskProposal, CAPABILITY).await?
        else { deny!() };
        if ModelOrigin::receipt_witness(&receipt)? != origin.receipt_witness { deny!() }
        let Some(arguments) = modeled_arguments(&receipt.request.arguments) else { deny!() };
        arguments
    } else {
        let Some((label, objective)) = literal(&input.source) else { deny!() };
        (label.to_owned(), objective)
    };
    let arguments = arguments(&label, &objective);
    let (service, connection, account, policy_source) = match task_account(tx, target.agent).await?
    {
        AccountState::Unavailable => deny!(),
        AccountState::Busy => return Ok(Gate::Busy),
        AccountState::Bound {
            service,
            connection,
            configuration,
            policy_source,
        } => (service, connection, configuration, policy_source),
    };
    let context = format!("round:{round}");
    let operation = operation_key(key, target.agent, &context, &identity.callback, connection)?;
    let snapshot = key.fingerprint_json(&configuration(
        account,
        &round,
        &room,
        &identity.input,
        &input.source,
        actor,
        identity.role,
        identity.modeled.as_ref(),
    ))?;
    let Some(approval) = query(
        "SELECT status, decision_source, decided_at IS NOT NULL AS decided,
                encrypted_arguments, encrypted_receipt, claimed_at IS NOT NULL AS claimed,
                finished_at IS NOT NULL AS finished,
                expires_at IS NULL OR expires_at>clock_timestamp() AS current
           FROM public.service_action_authorizations
          WHERE id=$1::text::uuid AND operation_key=$2 AND context_key=$3 AND agent_id=$4
            AND approver_user_id=$5 AND service_id=$6 AND connection_id=$7 AND policy_source=$8
            AND policy_version=$9 AND fingerprint=$10 AND configuration_fingerprint=$11
            AND source='mcp' AND capability_kind='tool' AND capability_name='task_run'
            AND runtime='internal' AND mode='ask' AND policy_name=$12
            AND cancelled_at IS NULL AND runtime_grant_id IS NULL AND runtime_grant_ref IS NULL
            AND runtime_permission_id IS NULL AND NOT dispatch_expected
            AND dispatch_claimed_at IS NULL AND deferred_payload_fingerprint IS NULL
          FOR UPDATE",
    )
    .bind(&request)
    .bind(&operation)
    .bind(&context)
    .bind(target.agent)
    .bind(actor)
    .bind(service)
    .bind(connection)
    .bind(policy_source)
    .bind(locked.try_get::<i32, _>("authorization_version")?)
    .bind(key.fingerprint_json(&arguments)?)
    .bind(snapshot)
    .bind(PROFILE)
    .fetch_optional(&mut **tx)
    .await?
    else {
        deny!()
    };
    let label = label.to_owned();
    Ok(Gate::Verified(Box::new(Prepared {
        identity,
        target,
        service,
        connection,
        locked,
        input,
        label,
        objective,
        arguments,
        approval,
        operation,
    })))
}

/// Locks the actionable receipt and authority in the caller's transaction.
/// The HTTP owner must still check its authenticated requester before release.
pub async fn verify_for_review(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    key: &FingerprintKey,
    request: &str,
) -> Result<ReviewCheck, Error> {
    let prepared = match prepare(tx, encryption, key, request).await? {
        Gate::Verified(prepared) => prepared,
        Gate::NotOwned => return Ok(ReviewCheck::NotOwned),
        Gate::Invalid => return Ok(ReviewCheck::Invalid),
        Gate::Busy => return Ok(ReviewCheck::Busy),
    };
    let Prepared {
        identity,
        target,
        service,
        connection,
        locked,
        arguments,
        approval,
        label,
        objective,
        ..
    } = *prepared;
    if locked.try_get::<bool, _>("effect_started")?
        || approval.try_get::<bool, _>("claimed")?
        || approval
            .try_get::<Option<&str>, _>("encrypted_receipt")?
            .is_some()
    {
        return Ok(ReviewCheck::Invalid);
    }
    let decision: Option<&str> = approval.try_get("decision_source")?;
    let decided: bool = approval.try_get("decided")?;
    let finished: bool = approval.try_get("finished")?;
    let current: bool = approval.try_get("current")?;
    let ciphertext: Option<&str> = approval.try_get("encrypted_arguments")?;
    let exact_arguments = || {
        ciphertext
            .and_then(|value| unseal::<Value>(encryption, value))
            .as_ref()
            == Some(&arguments)
    };
    let status = match approval.try_get::<&str, _>("status")? {
        "pending" if decision.is_none() && !decided && !finished && exact_arguments() => {
            if current {
                ReviewStatus::Pending
            } else {
                ReviewStatus::Expired
            }
        }
        "approved" if decision == Some("human") && decided && !finished && exact_arguments() => {
            if current {
                ReviewStatus::Approved
            } else {
                ReviewStatus::Expired
            }
        }
        "denied" if decision == Some("human") && decided && finished && ciphertext.is_none() => {
            ReviewStatus::Denied
        }
        "expired"
            if !current
                && finished
                && ciphertext.is_none()
                && (decision.is_none() && !decided || decision == Some("human") && decided) =>
        {
            ReviewStatus::Expired
        }
        _ => return Ok(ReviewCheck::Invalid),
    };
    Ok(ReviewCheck::Verified(Review {
        request: identity.request,
        round: identity.round,
        room: identity.room,
        input: identity.input,
        approver_user_id: identity.actor,
        role: identity.role,
        agent: target.agent,
        service,
        connection,
        label,
        objective,
        status,
        _proof: (),
    }))
}

/// The caller can commit the resulting Task, link and receipt with the exact
/// round's final assistant reply. Errors must abort the whole transaction.
pub(super) async fn execute_locked(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    key: &FingerprintKey,
    request: &str,
) -> Result<ResultState, Error> {
    macro_rules! deny {
        () => {
            return Ok(ResultState::Unavailable)
        };
    }
    let prepared = match prepare(tx, encryption, key, request).await? {
        Gate::Verified(prepared) => prepared,
        Gate::Busy => return Ok(ResultState::Busy),
        Gate::Invalid | Gate::NotOwned => deny!(),
    };
    let Prepared {
        identity,
        target,
        locked,
        input,
        label,
        objective,
        arguments,
        approval,
        operation,
        ..
    } = *prepared;
    let CheckpointIdentity {
        round,
        room,
        actor,
        input: input_id,
        request,
        ..
    } = identity;
    if approval.try_get::<Option<&str>, _>("decision_source")? != Some("human")
        || !approval.try_get::<bool, _>("decided")?
    {
        deny!()
    }
    let effect: bool = locked.try_get("effect_started")?;
    let claimed: bool = approval.try_get("claimed")?;
    let finished: bool = approval.try_get("finished")?;
    let sealed_arguments: Option<&str> = approval.try_get("encrypted_arguments")?;
    let encrypted_receipt: Option<&str> = approval.try_get("encrypted_receipt")?;
    let action = format!("task-create:{operation}");
    let existing = query(
        "SELECT l.task_id::text,
           t.agent_id=$3 AND t.requester_user_id=$4 AND t.data->>'messenger_message_id'=$5 AS valid
        FROM public.conversation_task_links l JOIN public.tasks t ON t.id=l.task_id
        WHERE l.round_id=$1::text::uuid AND l.action_key=$2 FOR SHARE OF l,t",
    )
    .bind(&round)
    .bind(&action)
    .bind(target.agent)
    .bind(actor)
    .bind(&input_id)
    .fetch_optional(&mut **tx)
    .await?;
    let existing = if let Some(row) = existing {
        if row.try_get::<Option<bool>, _>("valid")? != Some(true) {
            deny!()
        }
        Some(row.try_get::<String, _>("task_id")?)
    } else {
        None
    };
    match approval.try_get::<&str, _>("status")? {
        "completed" if effect && claimed && finished && sealed_arguments.is_none() => {
            let Some(receipt): Option<Receipt> =
                encrypted_receipt.and_then(|value| unseal(encryption, value))
            else {
                deny!()
            };
            if receipt.round == round
                && receipt.input == input_id
                && receipt.operation == operation
                && existing.as_deref() == Some(receipt.task_id.as_str())
            {
                return Ok(ResultState::Replayed(receipt));
            }
            deny!()
        }
        "approved"
            if !effect
                && !claimed
                && !finished
                && existing.is_none()
                && encrypted_receipt.is_none()
                && approval.try_get::<bool, _>("current")?
                && sealed_arguments
                    .and_then(|value| unseal::<Value>(encryption, value))
                    .as_ref()
                    == Some(&arguments) => {}
        _ => deny!(),
    }
    let task_id = insert_authorized(
        tx,
        Root {
            agent: target.agent,
            requester: actor,
            connection: target.connection,
            room: &room,
            round: &round,
            topic: locked.try_get("topic")?,
            contact: locked.try_get("contact")?,
            input: &input_id,
            remote_input: &input.remote,
            sender: &target.human_external,
            language: locked.try_get("language")?,
            action: &action,
            label: &label,
            objective: &objective,
            demand: &paragraph(&input.source),
        },
    )
    .await?;
    query("INSERT INTO public.conversation_task_links(id,round_id,task_id,action_key,notification_task_attempt_count)
           VALUES(gen_random_uuid(),$1::text::uuid,$2::text::uuid,$3,0)")
        .bind(&round).bind(&task_id).bind(&action).execute(&mut **tx).await?;
    let receipt = Receipt {
        task_id,
        round,
        input: input_id,
        operation,
    };
    let payload = serde_json::to_vec(&receipt).map_err(|_| integrity())?;
    let auth_rows = query(
        "UPDATE public.service_action_authorizations SET status='completed',
                claimed_at=clock_timestamp(), finished_at=clock_timestamp(), encrypted_arguments=NULL,
                encrypted_receipt=$2, notification_due_at=NULL, wake_due_at=NULL
          WHERE id=$1::text::uuid AND status='approved' AND (expires_at IS NULL OR expires_at>clock_timestamp())",
    ).bind(request).bind(encryption.fernet().encrypt(&payload)).execute(&mut **tx).await?.rows_affected();
    let round_rows = query(
        "UPDATE public.conversation_rounds SET effect_started=true, effect_started_at=clock_timestamp()
          WHERE id=$1::text::uuid AND NOT effect_started",
    ).bind(&receipt.round).execute(&mut **tx).await?.rows_affected();
    if (auth_rows, round_rows) != (1, 1) {
        return Err(integrity());
    }
    Ok(ResultState::Settled(receipt))
}

#[cfg(test)]
#[path = "chat_approved_task_tests.rs"]
mod tests;
