//! A directory page uses the same durable identity as the monitoring counters.
//! Only File Share can change traversal state or publish catalogue facts.
use super::{Batch, Claim, FileTraversal, PgConnection, Settings, Uuid, json};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt::Write;

pub(super) const KEY: &str = "memory.file_catalogue";

// A cancelled or excluded traversal cannot consume a pending retry. Acknowledge
// that page with zero effects, including when its last worker died during I/O.
pub(super) async fn retire(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH obsolete AS (
        SELECT r.id FROM dream_receipts r JOIN file_index_runs f
          ON f.id::text=r.prepared_payload#>>'{discovery,run_id}'
        WHERE r.mechanism_key=$1 AND r.subject_kind='file_directory' AND r.status='retry'
          AND f.status IN ('cancelled','excluded','partial','success')
        ORDER BY r.available_at,r.id LIMIT 100 FOR UPDATE OF r SKIP LOCKED)
        UPDATE dream_receipts SET status='success',result_count=0,updated_at=clock_timestamp(),
            last_error=NULL WHERE id IN (SELECT id FROM obsolete)",
    )
    .bind(KEY)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn claim(
    db: &mut PgConnection,
    config: &Settings,
    batch: &mut Batch,
) -> Result<Option<Claim>, sqlx::Error> {
    let Some(run) = FileTraversal::next(db).await? else {
        return Ok(None);
    };
    if !run.eligible(db).await? {
        return Ok(None);
    }

    let subject = format!("{}:{}", run.id, identity(run.frame(), run.scanned));
    let payload = json!({"discovery":{"identity":subject,"run_id":run.id}});
    let row = sqlx::query_as::<_, Claim>(
        "INSERT INTO dream_receipts AS r
           (id,mechanism_key,subject_kind,subject_id,attempts,lease_token,lease_owner,
            lease_expires_at,prepared_payload)
         VALUES(gen_random_uuid(),$1,'file_directory',$2,1,$3,'rust:dream',
                clock_timestamp()+make_interval(secs=>$4::integer),$5)
         ON CONFLICT(mechanism_key,subject_kind,subject_id) DO UPDATE SET
            status='running',attempts=r.attempts+1,lease_token=$3,lease_owner='rust:dream',
            lease_expires_at=excluded.lease_expires_at,prepared_payload=$5,
            updated_at=clock_timestamp(),last_error=NULL
         WHERE r.status='retry' AND r.available_at<=statement_timestamp() AND r.attempts<$6
         RETURNING id,lease_token,mechanism_key,subject_kind,subject_id,prepared_payload",
    )
    .bind(KEY)
    .bind(&subject)
    .bind(Uuid::new_v4())
    .bind(config.lease)
    .bind(payload)
    .bind(config.attempts)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(mut row) = row {
        run.start(db, batch).await?;
        row.directory = Some(run);
        return Ok(Some(row));
    }
    // A previous worker may have died on its final attempt, or a historical
    // retry may have a later deadline than the traversal itself.
    let (status, attempts, available): (String, i32, DateTime<Utc>) = sqlx::query_as(
        "SELECT status,attempts,available_at FROM dream_receipts
         WHERE mechanism_key=$1 AND subject_kind='file_directory' AND subject_id=$2",
    )
    .bind(KEY)
    .bind(subject)
    .fetch_one(&mut *db)
    .await?;
    // A lease can expire between recovery and selection. Leave running
    // receipts to the next recovery cycle, never charge an extra attempt.
    if status != "running" {
        run.defer(db, batch, attempts, available, status != "retry")
            .await?;
    }
    Ok(None)
}

// Python's json.dumps(sort_keys=True) uses spaces and ASCII escapes. Neither
// JSONB's key ordering nor a compact serializer produces that identity.
fn dump(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(dump).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => {
            let mut keys = map.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|k| format!("{}: {}", dump(&Value::String(k.clone())), dump(&map[k])))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        Value::String(_) => {
            let mut result = String::new();
            for c in value.to_string().chars() {
                if c.is_ascii() && c != '\u{7f}' {
                    result.push(c);
                } else {
                    for unit in c.encode_utf16(&mut [0; 2]) {
                        write!(&mut result, "\\u{unit:04x}").unwrap();
                    }
                }
            }
            result
        }
        _ => value.to_string(),
    }
}

pub(super) fn identity(frame: &Value, scanned: i32) -> String {
    if let Some(key) = frame["_dream_identity"]
        .as_str()
        .filter(|s| (1..=163).contains(&s.len()))
    {
        return key.into();
    }
    hex::encode(Sha256::digest(format!("[{}, {scanned}]", dump(frame))))
}
