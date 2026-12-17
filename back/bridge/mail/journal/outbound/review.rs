//! Shared approvals wake the original caller. Only a historical, unbound
//! approval owns an SMTP submission, after its durable claim has committed.
use super::*;
use crate::{
    app::{
        connection::runtime,
        messenger::choices,
        services::{authorization_read, authorization_views},
    },
    bridge::mail::{administration, indexed, smtp},
};
use axum::routing::post;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/mail/outbound/{delivery_id}/approve", post(approve))
        .route("/api/mail/outbound/{delivery_id}/reject", post(reject))
}

#[derive(Deserialize)]
struct Rejection {
    #[serde(default)]
    reason: String,
}

async fn approve(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    decide(&state, &actor, headers, id, None, None).await
}

async fn reject(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(review): Json<Rejection>,
) -> Result<Json<Value>, ApiError> {
    if review.reason.chars().count() > 2000 || review.reason.contains('\0') {
        return Err(invalid(&headers));
    }
    decide(
        &state,
        &actor,
        headers,
        id,
        Some(review.reason.trim().to_owned()),
        None,
    )
    .await
}

fn closed(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        localized(
            headers,
            [
                "Mail delivery no longer awaiting approval",
                "L’envoi n’attend plus d’approbation",
                "邮件已不再等待批准",
            ],
        ),
    )
}

fn forbidden(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Only the configured approver can review this delivery",
                "Seul l’approbateur désigné peut décider de cet envoi",
                "只有指定的审批人才能审核邮件",
            ],
        ),
    )
}

#[derive(FromRow)]
struct Delivery {
    agent_id: i32,
    connection_id: Option<i32>,
    approval_required: bool,
    authorization_id: Option<Uuid>,
    status: String,
    sender_address: String,
}

/// The Chat answer is already durable. A retry of that same answer may
/// finish the interaction, but cannot resubmit a claimed delivery.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn answer_approval(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    interaction: Uuid,
    processing_token: Uuid,
    metadata: &Value,
    option: &str,
) -> Result<(), ApiError> {
    let delivery = metadata["delivery_id"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| invalid(headers))?;
    let reason = match option {
        "approve" => None,
        "reject" => Some(String::new()),
        _ => return Err(invalid(headers)),
    };
    let claim = choices::MailApproval {
        interaction,
        processing_token,
        agent,
        delivery,
    };
    let status = match decide(state, actor, headers.clone(), delivery, reason, Some(claim)).await {
        Ok(_) => "RESOLVED",
        Err(e) if matches!(e.status(), StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) => {
            "EXPIRED"
        }
        Err(e) => return Err(e),
    };
    let mut tx = state.pool.begin().await?;
    crate::app::messenger::interaction_answer::finish_mail(
        &mut tx,
        interaction,
        processing_token,
        status,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn decide(
    state: &AppState,
    actor: &Actor,
    headers: HeaderMap,
    id: Uuid,
    reason: Option<String>,
    claim: Option<choices::MailApproval>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut tx = state.pool.begin().await?;
    let viewer = actor.user.id;
    actor.lock_grant(&mut tx, &headers, &["MAIL_EDIT"]).await?;
    if !authorize::lock_any(&mut tx, viewer, actor.role_id, &["PERMISSION_DECIDE"]).await? {
        return Err(forbidden(&headers));
    }
    let global = authorize::lock_any(&mut tx, viewer, actor.role_id, GLOBAL).await?;
    let delivery: Option<Delivery> = sqlx::query_as(
        "SELECT d.agent_id,d.connection_id,d.approval_required,d.authorization_id,
            d.status,d.sender_address FROM public.mail_outbound_deliveries d
         JOIN public.agents a ON d.agent_id=a.id AND a.deleted_at IS NULL
         WHERE d.id=$1 AND d.approver_user_id=$2 AND ($3 OR a.user_id=$2)
         FOR NO KEY UPDATE OF a,d",
    )
    .bind(id)
    .bind(viewer)
    .bind(global)
    .fetch_optional(&mut *tx)
    .await?;
    let approved = reason.is_none();
    if let Some(claim) = claim {
        if !authorize::lock_any(&mut tx, viewer, actor.role_id, &["CHAT_SEND"]).await? {
            return Err(forbidden(&headers));
        }
        if !claim.lock(&mut tx, actor, approved).await? {
            return Err(closed(&headers));
        }
        // A journal review, a detached connection or a previous SMTP claim
        // may have settled this answer before the handler resumed.
        if delivery.as_ref().is_none_or(|d| {
            d.agent_id != claim.agent
                || d.status != "pending_approval"
                || (approved && d.connection_id.is_none() && d.authorization_id.is_none())
        }) {
            return Ok(Json(Value::Null));
        }
    }
    let delivery = delivery.ok_or_else(|| forbidden(&headers))?;
    use crate::core::events::Fact;
    let mut reviewed = false;
    let mut submitted = None;
    let mut description =
        "Authorization recorded; the original caller resumes the prepared Mail operation";
    if let Some(request) = delivery.authorization_id {
        let reviews = authorization_reviews(&mut tx, &[request]).await?;
        let review = reviews
            .get(&request)
            .filter(|r| {
                r.agent_id == delivery.agent_id
                    && r.approver_user_id == viewer
                    && r.connection_id == delivery.connection_id
            })
            .ok_or_else(|| forbidden(&headers))?;
        let settled = if approved {
            matches!(
                review.status.as_str(),
                "approved" | "executing" | "completed"
            )
        } else {
            review.status == "denied"
        };
        if !settled {
            if review.status != "pending"
                || !matches!(delivery.status.as_str(), "pending_approval" | "claimed")
            {
                return Err(closed(&headers));
            }
            // Python marks a prepared delivery approval_required when binding
            // it. Native proposals verify the sealed MIME and recovery proof.
            let accepted = if delivery.approval_required {
                authorization_views::answer_once(&mut tx, actor, request, approved).await?
            } else {
                authorization_read::answer(
                    &mut tx,
                    state.encryption.as_deref(),
                    authorization_read::Scope {
                        viewer,
                        manage_all: global,
                    },
                    actor,
                    request,
                    approved,
                    false,
                )
                .await
                .map_err(|_| closed(&headers))?
                    == Some(true)
            };
            if !accepted {
                return Err(closed(&headers));
            }
            reviewed = true;
            if let Some(text) = &reason {
                sqlx::query("UPDATE public.mail_outbound_deliveries SET rejection_reason=nullif($2,''),updated_at=now() WHERE id=$1")
                    .bind(id).bind(text).execute(&mut *tx).await?;
            }
        }
    } else {
        if delivery.status != "pending_approval" {
            return Err(closed(&headers));
        }
        let status = if approved {
            let connection = delivery.connection_id.ok_or_else(|| closed(&headers))?;
            let account =
                runtime::managed_mail_account(&mut tx, connection, actor, global, &headers)
                    .await?
                    .filter(|a| a.active && a.agent_id == delivery.agent_id)
                    .ok_or_else(|| closed(&headers))?;
            let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
            let config = &account.protocol;
            let params = account
                .values
                .consent_parameters(key)
                .ok_or_else(|| closed(&headers))?;
            let email_key = config["param_map"]["email_address"]
                .as_str()
                .unwrap_or("email_address");
            if account.values.is_secret(email_key)
                || !params[email_key]
                    .as_str()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case(&delivery.sender_address))
                || !indexed::valid_account(&params, config, &account.values)
            {
                return Err(closed(&headers));
            }
            let imap = administration::configuration(config, &account.values, Some(key))
                .map_err(|_| closed(&headers))?;
            let allowed =
                indexed::allowed_mailboxes(&params, config).ok_or_else(|| closed(&headers))?;
            let settings = administration::smtp_configuration(config, &account.values, key)
                .map_err(|_| closed(&headers))?;
            let (raw,addresses):(Option<Vec<u8>>, SqlJson<Vec<String>>)=sqlx::query_as(
                "SELECT raw_message,to_addresses || cc_addresses || bcc_addresses
                 FROM public.mail_outbound_deliveries WHERE id=$1 AND coalesce(octet_length(raw_message),0)<=75000000")
                .bind(id).fetch_optional(&mut *tx).await?.ok_or_else(||closed(&headers))?;
            if let Some(mime) = raw {
                let mut seen = BTreeSet::new();
                let recipients = addresses
                    .0
                    .into_iter()
                    .filter(|s| seen.insert(s.clone()))
                    .collect::<Vec<_>>();
                submitted = Some((
                    settings,
                    delivery.sender_address,
                    recipients,
                    mime,
                    imap,
                    allowed,
                ));
                "submitting"
            } else {
                description = "The durable Mail payload is unavailable";
                "error"
            }
        } else {
            "rejected"
        };
        let changed=sqlx::query("UPDATE public.mail_outbound_deliveries SET status=$2,reviewed_by_user_id=$3,
            reviewed_at=now(),rejection_reason=nullif($4,''),updated_at=now(),approval_notification_after=NULL
            WHERE id=$1 AND status='pending_approval' AND authorization_id IS NULL")
            .bind(id).bind(status).bind(viewer).bind(&reason).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(closed(&headers));
        }
        choices::expire_mail_approval(&mut tx, delivery.agent_id, id).await?;
        reviewed = true;
    }
    if !approved {
        let scope = Scope {
            global,
            viewer,
            include_work: false,
        };
        let mut page = deliveries(&mut tx, &scope, &Filters::default(), None, Some(id)).await?;
        let result = page["items"]
            .as_array_mut()
            .and_then(Vec::pop)
            .ok_or_else(ApiError::internal)?;
        Fact::MailOutboundRejected.commit_if(tx, reviewed).await?;
        return Ok(Json(result));
    }
    let mut facts = Vec::new();
    if reviewed { facts.push(Fact::MailOutboundApproved); }
    if submitted.is_some() { facts.push(Fact::MailOutboundSubmitting); }
    crate::core::events::commit(tx, facts).await?;
    if let Some((settings, sender, recipients, mime, imap, allowed)) = submitted {
        let pool = state.pool.clone();
        // Keep the durable outcome even if the HTTP caller disconnects during DATA.
        description=tokio::spawn(async move {
            use smtp::Submission::*;
            let (status,code,accepted,rejected,message)=match smtp::submit(settings,sender,recipients.clone(),mime).await {
                Accepted{accepted,rejected}=>("sent",Some(250i32),accepted,rejected,"Accepted by the SMTP submission server"),
                Rejected(code)=>("error",Some(i32::from(code)),0,0,"The SMTP server definitively rejected the message"),
                Uncertain=>("uncertain",None,0,0,"SMTP submission outcome is uncertain; it was not retried"),
            };
            let result=sqlx::query("UPDATE public.mail_outbound_deliveries SET status=$2,smtp_response_code=$3,
                accepted_recipients=$4,rejected_recipients=$5,sent_at=CASE WHEN $2='sent' THEN now() END,updated_at=now()
                WHERE id=$1 AND status='submitting' AND authorization_id IS NULL")
                .bind(id).bind(status).bind(code).bind(accepted).bind(rejected).execute(&pool).await?;
            if result.rows_affected()!=1 {return Err(sqlx::Error::RowNotFound);}
            if status=="sent" {
                let mut tx=pool.begin().await?;
                let stored:Option<(String,Vec<u8>)>=sqlx::query_as("SELECT rfc_message_id,raw_message FROM public.mail_outbound_deliveries WHERE id=$1 AND status='sent' AND raw_message IS NOT NULL FOR UPDATE").bind(id).fetch_optional(&mut *tx).await?;
                let archived=if let Some((message_id,body))=stored {crate::bridge::mail::imap::search::save(imap,allowed,message_id,body).await.is_ok()}else{false};
                tx.commit().await?;
                for recipient in recipients {
                    if crate::app::contact::observe_sent_recipient(&pool,delivery.agent_id,&recipient).await.is_err(){tracing::warn!("Mail recipient projection deferred");}
                }
                if !archived {return Ok("Accepted by SMTP. Sent copy unavailable. Do not retry SMTP.");}
            }
            Ok(message)
        }).await.map_err(|_|ApiError::internal())??;
    }
    let receipt: Value=sqlx::query_scalar("SELECT jsonb_build_object(
        'delivery_id',id,'status',status,'message_id',rfc_message_id,'accepted_recipients',accepted_recipients,
        'rejected_recipients',rejected_recipients,'disclosure_version',ai_disclosure_version,'detail',$2::text)
        FROM public.mail_outbound_deliveries WHERE id=$1")
        .bind(id).bind(description).fetch_one(&state.pool).await?;
    Ok(Json(receipt))
}
