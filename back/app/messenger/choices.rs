//! A model may transmit only the exact, authenticated, one-time decision
//! already expressed in the current direct Chat message.
use super::{
    native_input::{self, Target},
    process_choices::{Participant, Recipient},
};
use crate::{
    app::{
        harness::contracts::InferenceError,
        services::{
            authorization_read::{self, Scope},
            native_capabilities,
            team_directory::approval,
        },
    },
    core::{
        params::crypto::Encryption,
        user::{self, Actor},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
fn db(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(super) fn options() -> Value {
    json!([{"id":"allow","label":"Allow once"},{"id":"deny","label":"Deny once"},
        {"id":"allow_always","label":"Always allow"},{"id":"deny_always","label":"Always deny"}])
}
async fn channel(tx: &mut Tx<'_>, agent: i32, user: i32) -> Result<Recipient, InferenceError> {
    let recipient = Recipient::admit(tx, agent, user).await?;
    let (_, service, connection) = recipient.identity();
    if native_capabilities::choice_access(tx, agent).await? != (service, connection)
        || !native_input::connection_channel_enabled(tx, service, connection)
            .await
            .map_err(db)?
        || !crate::core::authorize::lock_any(tx, user, None, &["PERMISSION_DECIDE"])
            .await
            .map_err(db)?
    {
        return Err(DENIED);
    }
    Ok(recipient)
}

pub(crate) async fn notify(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    request: Uuid,
    detail: &str,
) -> Result<(), InferenceError> {
    let recipient = match channel(tx, agent, user).await {
        Err(InferenceError::Forbidden) => return Ok(()),
        other => other?,
    };
    let interaction = recipient
        .ask_once(tx, request, "Directory access", detail)
        .await?;
    let linked=sqlx::query("WITH linked AS (
        UPDATE public.service_action_authorizations SET interaction_id=$2,notification_due_at=NULL
        WHERE id=$1 AND status='pending' AND approver_user_id=$3 AND agent_id=$4 AND interaction_id IS NULL RETURNING expires_at)
        UPDATE public.messenger_interactions i SET expires_at=linked.expires_at FROM linked WHERE i.id=$2")
       .bind(request).bind(interaction).bind(user).bind(agent).execute(&mut **tx).await.map_err(db)?.rows_affected();
    if linked != 1 {
        return Err(DENIED);
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    interaction: Uuid,
    request: Uuid,
    agent: i32,
    user: i32,
    role: i32,
    family: String,
    version: i32,
    room: Uuid,
    service: i32,
    connection: i32,
    round: Uuid,
    message: Uuid,
    reference: String,
    approved: bool,
    fingerprint: String,
}
fn explicit(text: &str, reference: &str) -> Option<bool> {
    for (command, value) in [
        ("allow", true),
        ("deny", false),
        ("autoriser", true),
        ("refuser", false),
    ] {
        if text
            .trim()
            .eq_ignore_ascii_case(&format!("{command} #{reference}"))
        {
            return Some(value);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn seal(
    tx: &mut Tx<'_>,
    key: &Encryption,
    actor: &Actor,
    target: &Target,
    interaction: Uuid,
    message: Uuid,
    reply: Option<Uuid>,
    text: &str,
) -> Result<(), InferenceError> {
    let (Some(role), Some(family)) = (actor.role_id, actor.session_family.clone()) else {
        return Err(DENIED);
    };
    let user = actor.user.id;
    if !actor.web_session
        || user != target.requester
        || !approval::lock_human_privilege(tx, actor, role, "PERMISSION_DECIDE").await?
    {
        return Err(DENIED);
    }
    let (request,reference,fingerprint):(Uuid,String,String)=sqlx::query_as(
        "SELECT a.id,i.reference,a.fingerprint FROM public.messenger_interactions i
         JOIN public.service_action_authorizations a ON a.interaction_id=i.id AND a.agent_id=i.agent_id
         WHERE i.id=$1 AND i.room_id=$2 AND a.approver_user_id=$3 AND a.status='pending' AND i.status='PENDING'
            AND ($4::text IS NULL OR i.prompt_message_id=$4) FOR SHARE OF i,a")
        .bind(interaction).bind(target.room_id.to_string()).bind(user).bind(reply.map(|v|v.to_string()))
        .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?;
    let approved = explicit(text, &reference).ok_or(InferenceError::InvalidRequest(
        "An exact allow or deny response and its reference are required.",
    ))?;
    let round=sqlx::query_scalar("SELECT round_id FROM public.conversation_round_messages WHERE message_id=$1 AND role='input' FOR SHARE").bind(message).fetch_one(&mut **tx).await.map_err(db)?;
    let intent = Intent {
        interaction,
        request,
        agent: target.agent_id,
        user,
        role,
        family,
        version: actor.auth_version,
        room: target.room_id,
        service: target.service_id,
        connection: target.connection_id,
        round,
        message,
        reference,
        approved,
        fingerprint,
    };
    let sealed = key.encrypt(&serde_json::to_string(&intent).map_err(|_| DENIED)?);
    let count=sqlx::query("UPDATE public.conversation_round_attempts a
        SET inference_admission=a.inference_admission||jsonb_build_object('native_choice',$2::text)
        WHERE round_id=$1 AND attempt_number=1 AND status='CLAIMED' AND NOT (inference_admission?'native_choice')
          AND (SELECT array_agg(message_id) FROM public.conversation_round_messages WHERE round_id=$1 AND role='input')=ARRAY[$3::uuid]")
        .bind(round).bind(sealed).bind(message).execute(&mut **tx).await.map_err(db)?.rows_affected();
    if count != 1 {
        return Err(DENIED);
    }
    Ok(())
}

pub(crate) struct Ticket {
    user: i32,
    room: Uuid,
    agent: i32,
    round: Uuid,
    sealed: String,
    service: i32,
    connection: i32,
}
impl Ticket {
    pub(crate) async fn bind(
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
        room: Uuid,
        round: Uuid,
        attempt: Uuid,
    ) -> Result<Self, InferenceError> {
        let sealed=sqlx::query_scalar("SELECT inference_admission->>'native_choice' FROM public.conversation_round_attempts
            WHERE round_id=$1 AND id=$2 AND status='CLAIMED' AND inference_admission->>'native_choice' IS NOT NULL FOR SHARE")
            .bind(round).bind(attempt).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?;
        let (_, service, connection) = channel(tx, agent, user).await?.identity();
        Participant::lock(tx, agent, user, room).await?;
        Ok(Self {
            user,
            room,
            agent,
            round,
            sealed,
            service,
            connection,
        })
    }
    pub(crate) fn account(&self) -> (i32, i32) {
        (self.service, self.connection)
    }
    pub(crate) async fn resolve(
        self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        args: &Value,
        dispatch: bool,
    ) -> Result<Value, InferenceError> {
        let intent: Intent = serde_json::from_str(&key.decrypt(&self.sealed).map_err(|_| DENIED)?)
            .map_err(|_| DENIED)?;
        let option = if intent.approved { "allow" } else { "deny" };
        let reference = args["reference"].as_str().ok_or(DENIED)?.trim();
        if (
            intent.user,
            intent.agent,
            intent.room,
            intent.service,
            intent.connection,
            intent.round,
        ) != (
            self.user,
            self.agent,
            self.room,
            self.service,
            self.connection,
            self.round,
        ) || args.as_object().is_none_or(|o| o.len() != 2)
            || args["option_id"] != option
            || !reference
                .strip_prefix('#')
                .unwrap_or(reference)
                .eq_ignore_ascii_case(&intent.reference)
        {
            return Err(DENIED);
        }
        let actor = Actor {
            user: user::profile(&mut **tx, self.user)
                .await
                .map_err(|_| DENIED)?,
            role_id: Some(intent.role),
            web_session: true,
            session_family: Some(intent.family),
            auth_version: intent.version,
            api_token_label: None,
            api_token_hash: None,
        };
        if !approval::lock_human_privilege(tx, &actor, intent.role, "PERMISSION_DECIDE").await? {
            return Err(DENIED);
        }
        let (status,resolution,text,prompt,decision,human):(String,Option<Value>,String,String,String,bool)=sqlx::query_as(
           "SELECT i.status,i.resolution,m.text,i.prompt_message_id,a.status,a.decision_source IS NOT DISTINCT FROM 'human'
             FROM public.messenger_interactions i
             JOIN public.service_action_authorizations a ON a.interaction_id=i.id AND a.id=$2 AND a.agent_id=i.agent_id
             JOIN public.conversation_round_messages l ON l.round_id=$3 AND l.role='input' AND l.message_id=$4
             JOIN public.messenger_messages m ON m.id=l.message_id AND m.messenger_room_id=$5 AND m.connection_id=$6
             JOIN public.messenger_users u ON u.id=m.sender_messenger_user_id AND u.external_id=i.user_id AND u.service_id=i.service_id
             JOIN public.messenger_messages p ON p.id::text=i.prompt_message_id AND p.messenger_room_id=$5 AND p.deleted_at IS NULL
             WHERE i.id=$1 AND i.reference=$7 AND i.room_id=$5::uuid::text AND i.connection_id=$6 AND i.service_id=$8 AND i.agent_id=$9
             AND i.user_id='user:'||$10::int::text AND i.kind='tool_action_authorization' AND NOT i.free_text
             AND (i.options=$11 OR i.options=($11::jsonb - 3 - 2))
             AND i.metadata->'native_decision'='true'::jsonb AND i.metadata->>'authorization_request_id'=a.id::text
             AND p.metadata->'native_decision'=to_jsonb(i.id) AND p.direction='outbound' AND p.journal_position<m.journal_position
             AND a.approver_user_id=$10 AND a.fingerprint=$12 AND a.source='mcp' AND a.mode='ask' AND a.runtime='internal'
             AND a.capability_name IN ('team_list','agent_list','team_members')
             AND m.direction='inbound' AND m.platform='internal' AND m.deleted_at IS NULL AND m.status='admitted'
             AND m.service_id=i.service_id AND m.requester_user_id=$10 AND u.galaris_user_id=$10 AND NOT u.is_ai AND u.deleted_at IS NULL
             AND NOT EXISTS(SELECT FROM public.messenger_messages n WHERE n.messenger_room_id=$5
               AND n.direction='inbound' AND n.deleted_at IS NULL AND n.journal_position>m.journal_position)
             FOR SHARE OF l,m,u,p FOR UPDATE OF a,i")
             .bind(intent.interaction).bind(intent.request).bind(self.round).bind(intent.message).bind(self.room).bind(self.connection)
             .bind(&intent.reference).bind(self.service).bind(self.agent).bind(self.user).bind(options()).bind(&intent.fingerprint)
             .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(DENIED)?;
        if explicit(&text, &intent.reference) != Some(intent.approved) {
            return Err(DENIED);
        }
        let proof = json!({"option_id":option,"message_id":intent.message,"round":self.round});
        if dispatch && status == "PENDING" && decision == "pending" && !human {
            let scope = Scope {
                viewer: self.user,
                manage_all: false,
            };
            if Box::pin(authorization_read::answer(
                tx,
                Some(key),
                scope,
                &actor,
                intent.request,
                intent.approved,
                false,
            ))
            .await?
                != Some(true)
            {
                return Err(DENIED);
            }
            let n=sqlx::query("UPDATE public.messenger_interactions SET status='RESOLVED',resolved_at=clock_timestamp(),resolution=$2
                WHERE id=$1 AND status='PENDING' AND (expires_at IS NULL OR expires_at>clock_timestamp())")
                .bind(intent.interaction).bind(&proof).execute(&mut **tx).await.map_err(db)?.rows_affected();
            if n != 1 {
                return Err(DENIED);
            }
            super::notify_message(
                tx,
                self.room,
                Uuid::parse_str(&prompt).map_err(|_| DENIED)?,
                false,
            )
            .await
            .map_err(db)?;
        } else if status != "RESOLVED"
            || resolution.as_ref() != Some(&proof)
            || !human
            || !(if intent.approved {
                matches!(decision.as_str(), "approved" | "executing" | "completed")
            } else {
                decision == "denied"
            })
        {
            return Err(DENIED);
        }
        Ok(
            json!({"reference":intent.reference,"kind":"tool_action_authorization","option_id":option,"applied":true,"status":"RESOLVED"}),
        )
    }
}

mod reconciliation;
pub(crate) use reconciliation::sync_authorizations;

pub(crate) async fn expire_mail_approval(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    id: uuid::Uuid,
) -> Result<(), sqlx::Error> {
    let prompts = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        "UPDATE public.messenger_interactions SET expires_at=clock_timestamp()
         WHERE agent_id=$1 AND metadata->>'idempotency_key'=$2 AND kind='mail_approval'
           AND status='PENDING' AND (expires_at IS NULL OR expires_at>clock_timestamp())
         RETURNING room_id,prompt_message_id",
    )
    .bind(agent)
    .bind(format!("mail-approval:{id}"))
    .fetch_all(&mut **tx)
    .await?;
    for (room, prompt) in prompts {
        if let (Some(room), Some(prompt)) = (room, prompt)
            && let Ok(room) = Uuid::parse_str(&room)
        {
            super::notify_chat_message(tx, room, &prompt, false).await?;
        }
    }
    Ok(())
}

/// Identity of a committed decision. The Mail journal locks the delivery
/// first, matching the order in which a journal review withdraws the prompt.
pub(crate) struct MailApproval {
    pub(crate) interaction: Uuid,
    pub(crate) processing_token: Uuid,
    pub(crate) agent: i32,
    pub(crate) delivery: Uuid,
}

impl MailApproval {
    pub(crate) async fn lock(
        &self,
        tx: &mut Tx<'_>,
        actor: &Actor,
        approved: bool,
    ) -> Result<bool, sqlx::Error> {
        let row = sqlx::query(
            "SELECT id FROM public.messenger_interactions
             WHERE id=$1 AND processing_token=$2 AND status='PROCESSING'
               AND kind='mail_approval' AND agent_id=$3 AND user_id=$4
               AND metadata->>'delivery_id'=$5 AND metadata->>'idempotency_key'=$6
               AND resolution#>>'{metadata,delivery_id}'=$5
               AND resolution#>>'{metadata,idempotency_key}'=$6
               AND resolution->>'option_id'=$7
               AND processing_expires_at>clock_timestamp() FOR UPDATE",
        )
        .bind(self.interaction)
        .bind(self.processing_token)
        .bind(self.agent)
        .bind(format!("user:{}", actor.user.id))
        .bind(self.delivery.to_string())
        .bind(format!("mail-approval:{}", self.delivery))
        .bind(if approved { "approve" } else { "reject" })
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.is_some())
    }
}
