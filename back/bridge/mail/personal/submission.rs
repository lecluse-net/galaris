//! A web session can send from a personal or managed agent account. Commit the unique
//! reservation before SMTP DATA, including for unsuccessful or lost replies.
use super::*;
use crate::bridge::mail::{
    agent::{Attachment, Message, attachment_limit},
    smtp::{self, Submission},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use sqlx::PgPool;
use uuid::Uuid;

pub(in crate::bridge::mail) mod scheduled;
pub(crate) use scheduled::serve;

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid message or attachment",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    filename: String,
    content_base64: String,
}

fn compose(mut input: Value, account: &Account) -> Result<(Message, Option<String>), ApiError> {
    let fields = input.as_object_mut().ok_or_else(invalid)?;
    let source = fields
        .remove("reply_to_ref")
        .map(serde_json::from_value::<String>)
        .transpose()
        .map_err(|_| invalid())?;
    let files: Vec<File> =
        serde_json::from_value(fields.remove("attachments").unwrap_or_else(|| json!([])))
            .map_err(|_| invalid())?;
    if let Some(uris) = fields.remove("attachment_uris")
        && !uris.is_null()
        && !uris.as_array().is_some_and(Vec::is_empty)
    {
        // This endpoint has no authority to open server-side resources.
        return Err(invalid());
    }
    let mut mail = Message::parse(input, account.sender.as_deref().ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    if !files.is_empty() {
        let limit = attachment_limit(&account.limits, "max_attachment_mb", 10)
            .map_err(|_| invalid())?;
        let mut remaining = attachment_limit(&account.limits, "max_total_attachment_mb", 20)
            .map_err(|_| invalid())?;
        for file in files {
            let name =
                crate::core::storage::display_component(&file.filename).ok_or_else(invalid)?;
            let content = STANDARD
                .decode(&file.content_base64)
                .map_err(|_| invalid())?;
            if content.len() > limit {
                return Err(invalid());
            }
            remaining = remaining.checked_sub(content.len()).ok_or_else(invalid)?;
            mail.attachments.push(Attachment {
                name,
                content,
                media_type: "application/octet-stream".into(),
            });
        }
    }
    Ok((mail, source))
}

pub(super) async fn send(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(mut input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, account, owner) = Access::writer(&state, &actor, &headers, id).await?;
    let fingerprint = hex::encode(
        state
            .encryption
            .as_deref()
            .ok_or_else(ApiError::internal)?
            .authenticate(
                b"personal-mail/submission/v1",
                &serde_json::to_vec(&(actor.user.id, id, &account.fingerprint, &input))
                    .map_err(|_| invalid())?,
            ),
    );
    let when = input.as_object_mut().and_then(|v| v.remove("send_at"))
        .map(serde_json::from_value::<chrono::DateTime<chrono::Utc>>).transpose().map_err(|_| invalid())?;
    let draft: Option<(Uuid, i32)> = input
        .as_object_mut()
        .and_then(|v| v.remove("draft"))
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| invalid())?;
    let (mut mail, source) = compose(input, &account)?;
    let reservation = Reservation {
        delivery: Uuid::new_v4(),
        connection: id,
        user: actor.user.id,
        fingerprint,
        draft,
    };
    let valid_key = draft.is_none_or(|(draft_id, revision)| {
        mail.key == format!("draft-{draft_id}-{revision}")
    });
    let preflight = source.is_some();
    // Replays never fetch the original message. A changed request using a
    // reserved key still conflicts before a malformed draft key is rejected.
    if (preflight || !valid_key)
        && let Some(result) = reservation.previous(&mut tx, &mail.key).await?
    {
        return Ok(Json(result));
    }
    if let Some(reference) = source {
        tx.commit().await?;
        let original = account.parts(&reference, "").await?;
        mail.thread(&original);
        let (fresh, current, current_owner) = Access::writer(&state, &actor, &headers, id).await?;
        if current != account || current_owner != owner {
            return Err(unavailable());
        }
        tx = fresh;
    }
    if !valid_key {
        return Err(invalid());
    }
    let delivery = reservation.delivery;
    let message_id = mail.message_id(delivery);
    if let Some(when) = when {
        return scheduled::schedule(&state, tx, &actor, owner, &account, reservation, mail, message_id, when).await;
    }
    let result = json!({"delivery_id":delivery,"message_id":message_id,"status":"uncertain"});
    if let Some(previous) = reservation.reserve(&mut tx, &mail.key, &result, preflight).await? {
        return Ok(Json(previous));
    }
    let (sender, recipients, mime) = mail.into_human_submission(&message_id);
    tx.commit().await?;
    deliver(&state.pool, account, reservation, result, sender, recipients, mime, message_id).await
}

async fn deliver(
    pool: &PgPool, account: Account, reservation: Reservation, mut result: Value,
    sender: String, recipients: Vec<String>, mime: axum::body::Bytes, message_id: String,
) -> Result<Json<Value>, ApiError> {
    let outcome = smtp::submit(account.smtp, sender, recipients, mime.clone()).await;
    match outcome {
        Submission::Accepted { accepted, rejected } => {
            result["status"] = json!("sent");
            result["accepted_recipients"] = json!(accepted);
            result["rejected_recipients"] = json!(rejected);
        }
        Submission::Rejected(code) => {
            result["status"] = json!("error");
            result["smtp_response_code"] = json!(code);
        }
        Submission::UnsupportedUtf8 => {
            result["status"] = json!("error");
            result["detail"] = json!("The SMTP server does not advertise SMTPUTF8");
        }
        Submission::Uncertain => return Ok(Json(result)),
    }
    if result["status"] == "sent" {
        reservation.record(pool, &result, reservation.draft).await?;
        result["archived"] = json!(
            search::save(account.settings, account.allowed, message_id, mime)
                .await
                .is_ok()
        );
    }
    reservation.record(pool, &result, None).await?;
    if result["status"] == "sent" {
        // A cache eviction failure must never turn accepted SMTP into a retry.
        if let Ok(mut db) = pool.acquire().await {
            let _ = cache::invalidate(&mut db, reservation.connection, false).await;
        }
    }
    Ok(Json(result))
}

struct Reservation {
    delivery: Uuid,
    connection: i32,
    user: i32,
    fingerprint: String,
    draft: Option<(Uuid, i32)>,
}

impl Reservation {
    async fn previous(&self, db: &mut PgConnection, key: &str) -> Result<Option<Value>, ApiError> {
        let saved = sqlx::query_as::<_, (String, Value)>(
            "SELECT fingerprint,result FROM public.mail_personal_submissions
             WHERE connection_id=$1 AND idempotency_key=$2",
        )
        .bind(self.connection)
        .bind(key)
        .fetch_optional(db)
        .await?;
        match saved {
            Some((fingerprint, result)) if fingerprint == self.fingerprint => Ok(Some(result)),
            Some(_) => Err(conflict()),
            None => Ok(None),
        }
    }

    /// The unique reservation and the optional draft revision lock share one
    /// statement. A completed key can replay even after its draft was removed.
    /// A competing claim after preflight or after the snapshot remains a conflict.
    async fn reserve(
        &self, db: &mut PgConnection, key: &str, result: &Value, preflight: bool,
    ) -> Result<Option<Value>, ApiError> {
        let (draft, revision) = self.draft.unzip();
        let replay = sqlx::query_scalar::<_, Option<Value>>(
            "WITH previous AS (
                SELECT fingerprint,result FROM public.mail_personal_submissions
                WHERE NOT $9 AND connection_id=$2 AND idempotency_key=$3
             ), reserved AS (
                INSERT INTO public.mail_personal_submissions(id,connection_id,idempotency_key,fingerprint,result)
                SELECT $1,$2,$3,$4,$5 WHERE NOT EXISTS (SELECT FROM previous)
                  AND ($6::uuid IS NULL OR EXISTS (
                    SELECT FROM public.mail_drafts WHERE id=$6 AND connection_id=$2
                      AND user_id=$7 AND revision=$8 AND send_at IS NULL FOR UPDATE
                  ))
                ON CONFLICT(connection_id,idempotency_key) DO NOTHING RETURNING id
             )
             SELECT NULL::jsonb FROM reserved
             UNION ALL SELECT result FROM previous WHERE fingerprint=$4",
        )
        .bind(self.delivery)
        .bind(self.connection)
        .bind(key)
        .bind(&self.fingerprint)
        .bind(result)
        .bind(draft)
        .bind(self.user)
        .bind(revision)
        .bind(preflight)
        .fetch_optional(db)
        .await?;
        replay.ok_or_else(conflict)
    }

    /// Persist acceptance before IMAP. The exact submitted revision must
    /// disappear atomically with that receipt, leaving later edits intact.
    async fn record(
        &self, pool: &PgPool, result: &Value, consumed: Option<(Uuid, i32)>,
    ) -> Result<(), ApiError> {
        if let Some((id, revision)) = consumed {
            sqlx::query(
                "WITH sent AS (
                    UPDATE public.mail_personal_submissions SET result=$2 WHERE id=$1
                    RETURNING connection_id
                 )
                 DELETE FROM public.mail_drafts d USING sent s
                 WHERE d.id=$3 AND d.connection_id=s.connection_id AND d.user_id=$4 AND d.revision=$5",
            )
            .bind(self.delivery)
            .bind(result)
            .bind(id)
            .bind(self.user)
            .bind(revision)
            .execute(pool)
            .await?;
        } else {
            sqlx::query("UPDATE public.mail_personal_submissions SET result=$2 WHERE id=$1")
                .bind(self.delivery)
                .bind(result)
                .execute(pool)
                .await?;
        }
        Ok(())
    }
}

fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Submission key already reserved")
}
