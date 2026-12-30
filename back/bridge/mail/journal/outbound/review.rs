//! Shared approvals wake the original caller. Only a historical, unbound
//! approval owns an SMTP submission, after its durable claim has committed.
use super::*;
use crate::{
    app::{
        connection::runtime,
        messenger::choices,
        services::{authorization_read, authorization_views},
    },
    bridge::mail::{administration, imap, indexed, smtp},
};
use axum::{body::Bytes, routing::post};

pub(crate) fn approve_delivery() -> axum::routing::MethodRouter<AppState> {
    post(approve)
}

pub(crate) fn reject_delivery() -> axum::routing::MethodRouter<AppState> {
    post(reject)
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
    if review.reason.contains('\0') {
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
    let grants = actor.lock_grants(
        &mut tx,
        &headers,
        &["MAIL_EDIT"],
        &["PERMISSION_DECIDE", GLOBAL, "CHAT_SEND"],
    ).await?;
    if !grants.contains("PERMISSION_DECIDE") || (claim.is_some() && !grants.contains("CHAT_SEND")) {
        return Err(forbidden(&headers));
    }
    let global = grants.contains(GLOBAL);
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
                sqlx::query("UPDATE public.mail_outbound_deliveries SET rejection_reason=nullif($2,''),updated_at=now()
                    WHERE id=$1 AND rejection_reason IS DISTINCT FROM nullif($2,'')")
                    .bind(id).bind(text).execute(&mut *tx).await?;
            }
        }
    } else {
        if delivery.status != "pending_approval" {
            return Err(closed(&headers));
        }
        let transport = if approved {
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
            Some((settings, imap, allowed))
        } else {
            None
        };
        // Only the transaction that claims the historical delivery gets its
        // payload. A rejection must never transfer the MIME to the worker.
        let (raw, addresses): (Option<Vec<u8>>, SqlJson<Vec<String>>) = sqlx::query_as(
            "UPDATE public.mail_outbound_deliveries
             SET status=CASE WHEN $3::text IS NOT NULL THEN 'rejected'
                             WHEN raw_message IS NULL THEN 'error' ELSE 'submitting' END,
                 reviewed_by_user_id=$2,reviewed_at=now(),rejection_reason=nullif($3,''),
                 updated_at=now(),approval_notification_after=NULL
             WHERE id=$1 AND status='pending_approval' AND authorization_id IS NULL
             RETURNING CASE WHEN $3 IS NULL THEN raw_message END,
                       CASE WHEN $3 IS NULL THEN to_addresses || cc_addresses || bcc_addresses
                            ELSE '[]'::jsonb END",
        )
        .bind(id)
        .bind(viewer)
        .bind(&reason)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| closed(&headers))?;
        if let Some((settings, imap, allowed)) = transport {
            if let Some(mime) = raw {
                let mut seen = BTreeSet::new();
                let recipients = addresses
                    .0
                    .into_iter()
                    .filter(|s| seen.insert(s.clone()))
                    .collect::<Vec<_>>();
                submitted = Some(Prepared {
                    settings,
                    sender: delivery.sender_address,
                    recipients,
                    mime: Bytes::from(mime),
                    imap,
                    allowed,
                });
            } else {
                description = "The durable Mail payload is unavailable";
            }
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
    if let Some(submission) = submitted {
        // Keep the durable outcome even if the HTTP caller disconnects during DATA.
        let receipt = tokio::spawn(submission.submit(state.pool.clone(), id, delivery.agent_id))
            .await
            .map_err(|_| ApiError::internal())??;
        return Ok(Json(receipt));
    }
    let mut receipt: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {RECEIPT} FROM public.mail_outbound_deliveries WHERE id=$1"
    )))
    .bind(id)
    .fetch_one(&state.pool)
    .await?;
    receipt["detail"] = Value::from(description);
    Ok(Json(receipt))
}

const RECEIPT: &str = "jsonb_build_object(
    'delivery_id',id,'status',status,'message_id',rfc_message_id,'accepted_recipients',accepted_recipients,
    'rejected_recipients',rejected_recipients,'disclosure_version',ai_disclosure_version)";

struct Prepared {
    settings: imap::Settings,
    sender: String,
    recipients: Vec<String>,
    mime: Bytes,
    imap: imap::Settings,
    allowed: Vec<String>,
}

impl Prepared {
    async fn submit(self, pool: sqlx::PgPool, id: Uuid, agent: i32) -> Result<Value, sqlx::Error> {
        use smtp::Submission::*;
        let outcome = smtp::submit(
            self.settings, self.sender, self.recipients.clone(), self.mime.clone(),
        ).await;
        let (status, code, accepted, rejected, mut description) = match outcome {
            Accepted { accepted, rejected } => (
                "sent", Some(250i32), accepted, rejected, "Accepted by the SMTP submission server",
            ),
            Rejected(code) => (
                "error", Some(i32::from(code)), 0, 0, "The SMTP server definitively rejected the message",
            ),
            UnsupportedUtf8 => (
                "error",
                None,
                0,
                0,
                "The SMTP server does not advertise SMTPUTF8",
            ),
            Uncertain => (
                "uncertain", None, 0, 0, "SMTP submission outcome is uncertain; it was not retried",
            ),
        };
        let (archive_id, mut receipt): (Option<String>, Value) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE public.mail_outbound_deliveries SET status=$2,smtp_response_code=$3,
                accepted_recipients=$4,rejected_recipients=$5,
                sent_at=CASE WHEN $2='sent' THEN now() END,updated_at=now()
             WHERE id=$1 AND status='submitting' AND authorization_id IS NULL
             RETURNING CASE WHEN raw_message IS NOT NULL THEN rfc_message_id END,{RECEIPT}"
        )))
        .bind(id)
        .bind(status)
        .bind(code)
        .bind(accepted)
        .bind(rejected)
        .fetch_one(&pool)
        .await?;
        if status == "sent" {
            // The terminal state is durable. Archive the same bytes SMTP
            // accepted without holding a connection across IMAP.
            let archived = if let Some(message_id) = archive_id {
                imap::search::save(self.imap, self.allowed, message_id, self.mime).await.is_ok()
            } else {
                false
            };
            if crate::app::contact::observe_sent_recipients(&pool, agent, &self.recipients)
                .await
                .is_err()
            {
                tracing::warn!("Mail recipient projection deferred");
            }
            if !archived {
                description = "Accepted by SMTP. Sent copy unavailable. Do not retry SMTP.";
            }
        }
        receipt["detail"] = Value::from(description);
        Ok(receipt)
    }
}
