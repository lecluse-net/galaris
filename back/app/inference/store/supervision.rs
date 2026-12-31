//! Human supervision of physical calls. The initial visible attempt is
//! never sufficient to stop a generation. Recheck it under the owner locks.
use super::{PgConnection, REQUEST_VERSION, StoreError, Uuid, notify_changed, record_control};
use crate::{app::inference::document_summary::PRIVATE_REQUEST_FIELD, core::websocket};

pub(in crate::app::inference) enum Stop {
    Hidden,
    Detached,
    AlreadySettled,
    Requested { run: Uuid, attempt: Uuid },
}

pub(in crate::app::inference) async fn stop(
    db: &mut PgConnection,
    call: Uuid,
    owner: Option<i32>,
) -> Result<Stop, StoreError> {
    let target: Option<(Option<Uuid>, Option<Uuid>)> = sqlx::query_as(concat!(
        include_str!("../call_visibility.sql"),
        "SELECT c.inference_attempt_id,a.inference_id
         FROM supervisable_calls s JOIN llm_calls c USING(id)
         LEFT JOIN llm_inference_attempts a ON a.id=c.inference_attempt_id WHERE s.id=$3",
    ))
    .bind(owner)
    .bind(PRIVATE_REQUEST_FIELD)
    .bind(call)
    .fetch_optional(&mut *db)
    .await?;
    let (expected, id) = match target {
        None => return Ok(Stop::Hidden),
        Some((None, _)) => return Ok(Stop::Detached),
        Some((Some(_), None)) => return Err(StoreError::NotFound),
        Some((Some(attempt), Some(run))) => (attempt, run),
    };
    // Keep the lock order shared by both workers. The control route does not
    // need the prompt, execution authority, upstream key or lease token.
    let (status, generation, schema): (String, i32, Option<String>) = sqlx::query_as(
        "SELECT status::text,generation,request->>'schema_version'
         FROM llm_inferences WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(StoreError::NotFound)?;
    let (attempt, attempt_status): (Uuid, String) = sqlx::query_as(
        "SELECT id,status::text FROM llm_inference_attempts
         WHERE inference_id=$1 AND number=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(generation)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(StoreError::NotFound)?;
    let running: bool = sqlx::query_scalar(concat!(
        include_str!("../call_visibility.sql"),
        "SELECT c.status='running' FROM supervisable_calls s JOIN llm_calls c USING(id)
         WHERE c.id=$3 AND c.inference_attempt_id=$4 FOR UPDATE OF c",
    ))
    .bind(owner)
    .bind(PRIVATE_REQUEST_FIELD)
    .bind(call)
    .bind(expected)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(StoreError::NotFound)?;
    if attempt != expected || !running || !matches!(status.as_str(), "running" | "pausing") {
        return Ok(Stop::AlreadySettled);
    }
    if schema.as_deref() != Some(REQUEST_VERSION) || attempt_status != "running" {
        return Err(StoreError::Conflict(
            "Call is not controlled by the active native worker",
        ));
    }
    sqlx::query(
        "WITH changed AS (
           UPDATE llm_inferences SET status='stopping', revision=revision+1 WHERE id=$1 RETURNING id
         )
         INSERT INTO llm_inference_commands (id,inference_id,attempt_id,action,created_at)
         SELECT $2,id,$3,'stop',clock_timestamp() FROM changed",
    )
    .bind(id)
    .bind(Uuid::new_v4())
    .bind(expected)
    .execute(&mut *db)
    .await?;
    record_control(db, id).await?;
    notify_changed(db, id).await?;
    Ok(Stop::Requested { run: id, attempt })
}

pub(in crate::app::inference) enum Archive {
    Hidden,
    Protected,
    Archived(usize),
}

pub(in crate::app::inference) async fn archive(
    db: &mut PgConnection,
    id: Option<Uuid>,
    owner: Option<i32>,
    actor: i32,
) -> Result<Archive, sqlx::Error> {
    if let Some(id) = id {
        let Some(deleted) = sqlx::query_scalar::<_, bool>(concat!(
            include_str!("../call_visibility.sql"),
            "SELECT c.deleted_at IS NOT NULL FROM scoped_calls s JOIN llm_calls c USING(id)
             WHERE s.id=$3 FOR UPDATE OF c",
        ))
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
        else {
            return Ok(Archive::Hidden);
        };
        if deleted {
            return Ok(Archive::Archived(0));
        }
    }
    let ids: Vec<Uuid> = sqlx::query_scalar(concat!(
        include_str!("../call_visibility.sql"),
        ", policy AS (SELECT NULL::timestamptz AS cutoff, $3::uuid AS target, $4::integer AS actor)\n",
        include_str!("../call_retention.sql"),
        include_str!("../call_archive.sql"),
    ))
    .bind(owner)
    .bind(PRIVATE_REQUEST_FIELD)
    .bind(id)
    .bind(actor)
    .fetch_all(&mut *db)
    .await?;
    if id.is_some() && ids.is_empty() {
        return Ok(Archive::Protected);
    }
    // Preserve individual notices for selected calls. A global notice would
    // also remove protected calls from readers' panels.
    websocket::notify_many(
        db,
        "llm_call.delete",
        None,
        ids.iter().map(|id| serde_json::json!({"id":id})).collect(),
    )
    .await?;
    Ok(Archive::Archived(ids.len()))
}
