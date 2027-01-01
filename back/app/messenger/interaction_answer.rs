//! One exact Chat choice and its journal entry commit together. Non-local
//! delivery uses a fenced lease so a lost HTTP response cannot repeat capture.
use super::{decisions, native_input::Target, notify_message};
use crate::core::{authorize, http::ApiError, crypto::Encryption, user::Actor};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

mod authorization;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct MailClaim {
    pub token: Uuid,
    pub metadata: Value,
}

#[derive(sqlx::FromRow)]
struct Choice {
    id: Uuid,
    reference: String,
    title: String,
    kind: String,
    status: String,
    metadata: Value,
    label: Option<String>,
    previous: Option<String>,
    unexpired: bool,
    retry: bool,
    same_delivery: bool,
    prompt: Uuid,
    reply_to: String,
}

fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "This choice is no longer available.")
}

/// Services and remembered permissions lock the agent for writing. Do not
/// upgrade two concurrent readers of the same agent into competing writers.
pub(crate) async fn lock_room(
    db: &mut Tx<'_>,
    room: Uuid,
    requester: i32,
) -> Result<Option<i32>, sqlx::Error> {
    let membership = super::native_history::PERSONAL_ROOM_MEMBERSHIP;
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT a.id {membership}
         AND r.id=$2 AND r.kind='direct' AND m.role='owner'
         AND i.external_id='user:' || $1::integer::text
         FOR NO KEY UPDATE OF a FOR SHARE OF r,c,s,m,i"
    )))
    .bind(requester)
    .bind(room)
    .fetch_optional(&mut **db)
    .await
}

async fn lock(
    tx: &mut Tx<'_>,
    target: &Target,
    id: Uuid,
    option: &str,
) -> Result<Choice, ApiError> {
    // Match the permission endpoint's lock order (decision before prompt).
    sqlx::query(
        "SELECT id FROM public.permission_decisions WHERE interaction_id=$1
        AND agent_id=$2 AND approver_user_id=$3 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(target.agent_id)
    .bind(target.requester)
    .execute(&mut **tx)
    .await?;
    sqlx::query_as(
        "SELECT i.id,i.reference,i.title,i.kind,i.status,
          i.metadata - ARRAY['_body_html','_authorization_process_diagram','_reminder_due','_reminder_delays'] AS metadata,
          (SELECT v->>'label' FROM jsonb_array_elements(i.options) v
           WHERE v->'id'=to_jsonb($7::text) AND jsonb_typeof(v->'label')='string' LIMIT 1) AS label,
          i.resolution->>'option_id' AS previous,
          (i.expires_at IS NULL OR i.expires_at>clock_timestamp()) AS unexpired,
          coalesce(i.processing_expires_at<=clock_timestamp(),false) AS retry,
          coalesce(i.resolution->>'interaction_id'=i.id::text AND i.resolution->>'kind'=i.kind
            AND i.resolution->'metadata'->'delivery_id'=i.metadata->'delivery_id'
            AND i.resolution->'metadata'->'idempotency_key'=i.metadata->'idempotency_key', false)
            AS same_delivery,
          p.id AS prompt,p.remote_message_id AS reply_to
         FROM public.messenger_interactions i JOIN public.messenger_messages p
           ON i.prompt_message_id=p.id::text AND p.messenger_room_id=$2
           AND p.connection_id=i.connection_id AND p.service_id=i.service_id
           AND p.platform='internal' AND p.direction='outbound' AND p.deleted_at IS NULL
           AND p.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
         WHERE i.id=$1 AND i.room_id=$2::uuid::text AND i.agent_id=$3
           AND i.connection_id=$4 AND i.service_id=$5 AND i.user_id=$6
           AND (i.kind <> 'process_human_activity' OR
             (NOT i.free_text AND p.metadata->'native_process_question'=to_jsonb(i.id)))
         FOR UPDATE OF i FOR SHARE OF p")
        .bind(id).bind(target.room_id).bind(target.agent_id).bind(target.connection_id)
        .bind(target.service_id).bind(format!("user:{}",target.requester)).bind(option)
        .fetch_optional(&mut **tx).await?
        .ok_or_else(||ApiError::new(StatusCode::NOT_FOUND,"Interaction not found."))
}

pub(crate) async fn capture(
    tx: &mut Tx<'_>,
    key: Option<&Encryption>,
    actor: &Actor,
    target: &Target,
    id: Uuid,
    option: &str,
    language: Option<&str>,
) -> Result<Option<MailClaim>, ApiError> {
    if actor.user.id != target.requester {
        return Err(conflict());
    }
    let choice = lock(tx, target, id, option).await?;
    let mail = choice.kind == "mail_approval";
    // A BPMN decision belongs to the assigned Chat participant. It grants no
    // authority to approve a tool, a remembered permission or a mail delivery.
    let decision = if choice.kind == "process_human_activity" {
        if choice.metadata["native_human"] != true
            || choice.metadata["decision"] != true
            || choice.metadata["assigned_user_id"] != target.requester
            || choice.metadata["attempt_id"] != json!(id)
            || choice.metadata["idempotency_key"] != format!("process-human:{id}")
        {
            return Err(conflict());
        }
        Some(option.parse::<bool>().map_err(|_| conflict())?)
    } else {
        None
    };
    if decision.is_none() && choice.kind!="question" {
        let required: &[&str] = if mail {
            &["PERMISSION_DECIDE", "MAIL_EDIT"]
        } else {
            &["PERMISSION_DECIDE"]
        };
        let grants = authorize::lock_granted_codes_in(tx, actor.user.id, actor.role_id, required)
            .await?;
        if !required.iter().all(|code| grants.contains(*code)) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Permission decision access is required.",
            ));
        }
    }
    let label = choice
        .label
        .as_deref()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Unknown interaction option."))?;
    if mail {
        let delivery = choice.metadata["delivery_id"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok())
            .ok_or_else(conflict)?;
        if !matches!(option, "approve" | "reject")
            || choice.metadata["idempotency_key"] != format!("mail-approval:{delivery}")
        {
            return Err(conflict());
        }
    }
    let retry = match choice.status.as_str() {
        "RESOLVED" | "PROCESSING" if choice.previous.as_deref() == Some(option) => {
            if decision.is_some() && choice.status != "RESOLVED" {
                return Err(conflict());
            }
            if !mail || choice.status == "RESOLVED" || !choice.retry {
                return Ok(None);
            }
            if !choice.same_delivery {
                return Err(conflict());
            }
            true
        }
        "PENDING" if choice.unexpired => false,
        _ => return Err(conflict()),
    };
    if !retry {
        match choice.kind.as_str() {
            "process_human_activity" => {
                #[cfg(test)]
                crate::subscribe_response_events();
                if !super::questions::PROCESS_CHOICE.emit((
                    tx,id,target.agent_id,target.requester,decision.ok_or_else(conflict)?
                )).await.map_err(|_|ApiError::internal())??
                {
                    return Err(conflict());
                }
            }
            "remembered_permission" => {
                let decision = choice.metadata["permission_decision_id"]
                    .as_str()
                    .and_then(|v| Uuid::parse_str(v).ok())
                    .ok_or_else(conflict)?;
                decisions::resolve(
                    tx,
                    decision,
                    target.requester,
                    option,
                    Some((id, target.agent_id, label)),
                )
                .await?;
            }
            "tool_action_authorization" => {
                Box::pin(authorization::apply(
                    tx,
                    key,
                    actor,
                    target.agent_id,
                    id,
                    &choice.metadata,
                    option,
                ))
                .await?;
            }
            "question" | "mail_approval" => {}
            _ => return Err(conflict()),
        }
    }
    let token = mail.then(Uuid::new_v4);
    if choice.kind != "remembered_permission" {
        let mut resolution = json!({"interaction_id":id,"kind":choice.kind,"option_id":option,"metadata":choice.metadata,"text":label});
        if choice.kind=="question" {
            let answer=json!({"text":label,"option_id":option,"attachments":[]});
            if !super::questions::deliver(tx,target,id,&answer).await? {return Err(conflict())}
            resolution["answer"]=answer;
        }
        let changed=sqlx::query(
            "UPDATE public.messenger_interactions SET
                 status=CASE WHEN $2::uuid IS NULL THEN 'RESOLVED' ELSE 'PROCESSING' END,
                 processing_token=$2,
                 processing_expires_at=CASE WHEN $2 IS NOT NULL THEN clock_timestamp()+interval '30 seconds' END,
                 resolved_at=CASE WHEN $2 IS NULL THEN clock_timestamp() END,
                 resolution=CASE WHEN $4 THEN resolution ELSE $3 END
             WHERE id=$1 AND (($4 AND status='PROCESSING' AND processing_expires_at<=clock_timestamp())
               OR (NOT $4 AND status='PENDING' AND (expires_at IS NULL OR expires_at>clock_timestamp())))")
            .bind(id).bind(token).bind(resolution).bind(retry).execute(&mut **tx).await?;
        if changed.rows_affected() != 1 {
            return Err(conflict());
        }
        notify_message(tx, target.room_id, choice.prompt, false).await?;
    }
    if !retry {
        journal(tx, target, &choice, language, option, label).await?;
    }
    Ok(token.map(|token| MailClaim {
        token,
        metadata: choice.metadata,
    }))
}

async fn journal(
    tx: &mut Tx<'_>,
    target: &Target,
    choice: &Choice,
    language: Option<&str>,
    option: &str,
    label: &str,
) -> Result<(), ApiError> {
    let title = &choice.title;
    let reference = &choice.reference;
    let language = choice.metadata["language"]
        .as_str()
        .filter(|v| matches!(*v, "fr" | "en" | "zh"))
        .or(language);
    let text = match language {
        Some("fr") => format!("Réponse à « {title} » (#{reference}) : {label}"),
        Some("zh") => format!("对“{title}”的回复 (#{reference})：{label}"),
        _ => format!("Answer to “{title}” (#{reference}): {label}"),
    };
    let human = format!("user:{}", target.requester);
    let metadata = json!({"sender_id":human,"sender_display_name":target.speakers().0,
        "sender_is_ai":false,"interaction_reference":reference,"selected_option_id":option});
    let message = Uuid::new_v4();
    let result=sqlx::query("INSERT INTO public.messenger_messages
        (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
        messenger_user_id,sender_messenger_user_id,requester_user_id,room_id,user_id,text,reply_to,status,metadata)
        VALUES ($1,$2,$3,'internal',$4,'inbound',$5,$6,$6,$7,$8,$9,$10,$11,'admitted',$12)
        ON CONFLICT(connection_id,remote_message_id,direction) DO NOTHING")
        .bind(message).bind(target.connection_id).bind(target.service_id).bind(format!("interaction:{}:answer",choice.id))
        .bind(target.room_id).bind(target.sender_id).bind(target.requester).bind(&target.locator)
        .bind(human).bind(text).bind(&choice.reply_to).bind(metadata).execute(&mut **tx).await?;
    if result.rows_affected() != 1 {
        return Err(conflict());
    }
    notify_message(tx, target.room_id, message, true).await?;
    Ok(())
}

pub(crate) async fn finish_mail(
    tx: &mut Tx<'_>,
    interaction: Uuid,
    processing_token: Uuid,
    status: &str,
) -> Result<(), ApiError> {
    if !matches!(status, "EXPIRED" | "RESOLVED") {
        return Err(conflict());
    }
    let (room, prompt): (String, String) = sqlx::query_as(
        "UPDATE public.messenger_interactions SET status=$3,resolved_at=clock_timestamp(),
         processing_token=NULL,processing_expires_at=NULL
         WHERE id=$1 AND kind='mail_approval' AND status='PROCESSING' AND processing_token=$2
         RETURNING room_id,prompt_message_id",
    )
    .bind(interaction)
    .bind(processing_token)
    .bind(status)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(conflict)?;
    notify_message(
        tx,
        room.parse().map_err(|_| conflict())?,
        prompt.parse().map_err(|_| conflict())?,
        false,
    )
    .await?;
    Ok(())
}
