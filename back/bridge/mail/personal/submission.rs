//! A web session can send only from its own account. Commit the unique
//! reservation before SMTP DATA, including for unsuccessful or lost replies.
use super::*;
use crate::bridge::mail::{
    agent::{Attachment, Message, attachment_limit},
    smtp::{self, Submission},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use uuid::Uuid;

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
    if files.len() > 20 || fields.contains_key("attachment_uris") {
        return Err(invalid());
    }
    let mut mail = Message::parse(input, account.sender.as_deref().ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    if !files.is_empty() {
        let limit = attachment_limit(&account.limits, "max_attachment_mb", 10, 25)
            .map_err(|_| invalid())?;
        let mut remaining = attachment_limit(&account.limits, "max_total_attachment_mb", 20, 50)
            .map_err(|_| invalid())?;
        for file in files {
            let name = crate::core::storage::display_name(&file.filename).ok_or_else(invalid)?;
            if name.len() > 180 || name.contains(['/', '\\']) || name == "." || name == ".." {
                return Err(invalid());
            }
            let content = STANDARD
                .decode(&file.content_base64)
                .map_err(|_| invalid())?;
            if content.len() > limit {
                return Err(invalid());
            }
            remaining = remaining.checked_sub(content.len()).ok_or_else(invalid)?;
            mail.attachments.push(Attachment { name, content });
        }
    }
    Ok((mail, source))
}

pub(super) async fn send(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, &["MAIL_EDIT"]).await?;
    let (account, owner) = load(&mut tx, &state, id).await?;
    if owner != actor.user.id {
        return Err(unavailable());
    }
    let fingerprint = hex::encode(
        state
            .encryption
            .as_deref()
            .ok_or_else(ApiError::internal)?
            .authenticate(
                b"personal-mail/submission/v1",
                &serde_json::to_vec(&(owner, id, &account.fingerprint, &input))
                    .map_err(|_| invalid())?,
            ),
    );
    let (mut mail, source) = compose(input, &account)?;
    let previous = sqlx::query_as::<_, (String, Value)>(
        "SELECT fingerprint,result FROM mail_personal_submissions
        WHERE connection_id=$1 AND idempotency_key=$2",
    )
    .bind(id)
    .bind(&mail.key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((saved, result)) = previous {
        return if saved == fingerprint {
            Ok(Json(result))
        } else {
            Err(conflict())
        };
    }
    if let Some(reference) = source {
        tx.commit().await?;
        let original = account.parts(&reference, "").await?;
        mail.thread(&original).ok_or_else(invalid)?;
        tx = state.pool.begin().await?;
        actor.lock_grant(&mut tx, &headers, &["MAIL_EDIT"]).await?;
        let current = load(&mut tx, &state, id).await?;
        if current.0 != account || current.1 != owner {
            return Err(unavailable());
        }
    }
    let delivery = Uuid::new_v4();
    let message_id = format!(
        "<galaris-{delivery}@{}>",
        mail.sender.split_once('@').ok_or_else(invalid)?.1
    );
    let key = mail.key.clone();
    let (sender, recipients, mime) = mail.into_human_submission(&message_id);
    let mut result = json!({"delivery_id":delivery,"message_id":message_id,"status":"uncertain"});
    let inserted = sqlx::query(
        "INSERT INTO mail_personal_submissions(id,connection_id,idempotency_key,fingerprint,result)
        VALUES($1,$2,$3,$4,$5) ON CONFLICT(connection_id,idempotency_key) DO NOTHING",
    )
    .bind(delivery)
    .bind(id)
    .bind(&key)
    .bind(&fingerprint)
    .bind(&result)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(conflict());
    }
    tx.commit().await?;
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
        Submission::Uncertain => return Ok(Json(result)),
    }
    let save = |receipt: Value| {
        sqlx::query("UPDATE mail_personal_submissions SET result=$2 WHERE id=$1")
            .bind(delivery)
            .bind(receipt)
            .execute(&state.pool)
    };
    save(result.clone()).await?;
    if result["status"] == "sent" {
        result["archived"] = json!(
            search::save(account.settings, account.allowed, message_id, mime)
                .await
                .is_ok()
        );
        save(result.clone()).await?;
    }
    Ok(Json(result))
}

fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Submission key already reserved")
}
