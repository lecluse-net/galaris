//! Process projections are selected by canonical revision, including archives.
//! A retry only identifies its source. Memory rereads the current private data.
use super::{Claim, PgConnection, Tx, Uuid, Value, json};
use crate::app::memory;

#[cfg(test)]
#[path = "../tests/scheduler/process/mod.rs"]
mod tests;

pub(super) const KEY: &str = "memory.project_process";

pub(super) async fn count(db: &mut PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT count(*) FROM (",
        include_str!("process/pending.sql"),
        ") pending"
    ))
    .bind(KEY)
    .fetch_one(db)
    .await
}

pub(super) async fn claim(
    db: &mut PgConnection,
    token: Uuid,
    lease: i32,
) -> Result<Option<Claim>, sqlx::Error> {
    sqlx::query_as(concat!(
        "WITH candidate AS (",
        include_str!("process/pending.sql"),
        " ORDER BY definition_id IS NULL,created_at,definition_id,run_id LIMIT 1)
         INSERT INTO public.dream_receipts
            (id,mechanism_key,subject_kind,subject_id,attempts,lease_token,lease_owner,lease_expires_at)
         SELECT gen_random_uuid(),$1,'process_projection',subject,1,$2,'rust:dream',
                clock_timestamp()+make_interval(secs=>$3::integer)
         FROM candidate ON CONFLICT DO NOTHING
         RETURNING id,lease_token,mechanism_key,subject_kind,subject_id,prepared_payload"
    ))
    .bind(KEY)
    .bind(token)
    .bind(lease)
    .fetch_optional(db)
    .await
}

pub(super) async fn apply(tx: &mut Tx<'_>, row: &Claim) -> Result<(i32, Value), sqlx::Error> {
    let invalid = || sqlx::Error::Protocol("Invalid Process projection receipt".into());
    let mut parts = row.subject_id.splitn(3, ':');
    let kind = parts.next().ok_or_else(invalid)?;
    let id = parts.next().ok_or_else(invalid)?;
    let valid = match kind {
        "definition" => id.parse::<i32>().is_ok_and(|n| n > 0),
        "run" => Uuid::parse_str(id).is_ok(),
        _ => false,
    };
    if row.subject_kind != "process_projection" || !valid || parts.next().is_none() {
        return Err(invalid());
    }
    let payload = json!({"source_kind":kind,"source_id":id});
    if let Some(prepared) = &row.prepared_payload
        && prepared["_dream_stage"] != "evidence"
        && (prepared["source_kind"] != kind || prepared["source_id"] != id)
    {
        return Err(invalid());
    }
    let count = memory::project_process(tx, kind, id).await?;
    Ok((count, payload))
}
