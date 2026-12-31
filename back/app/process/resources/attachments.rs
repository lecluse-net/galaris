//! An attachment is a resource of its native run. Neither a known file UUID
//! nor the source URI stored on an import grants access to the underlying file.

use crate::{app::inference::contracts::InferenceError, core::storage};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow)]
struct Attachment {
    id: Uuid,
    uri: String,
    name: String,
    media_type: String,
    size: i64,
    checksum: String,
    storage_key: String,
}

impl Attachment {
    fn metadata(self) -> Value {
        json!({"uri":self.uri,"name":self.name,"size":self.size,
            "media_type":self.media_type,"checksum":self.checksum})
    }
}

/// A Chat result can name an attachment only while both the launching agent
/// and the original human participant can still read this exact run.
pub(crate) async fn reply_names(
    tx: &mut Tx<'_>,
    run: Uuid,
    agent: i32,
    user: i32,
    files: &[Uuid],
) -> Result<Vec<(String, String)>, InferenceError> {
    use super::{LOCKED_NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let rights = crate::core::authorize::lock_granted_codes_in(tx, user, None,
        &["PROCESS_READ","PROCESS_EDIT","PROCESS_ADMIN","AGENT_MANAGE_ALL"])
        .await.map_err(super::storage)?;
    if !["PROCESS_READ","PROCESS_EDIT","PROCESS_ADMIN"].iter().any(|key| rights.contains(*key)) {
        return Ok(Vec::new());
    }
    let allowed = sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(format!(
        "{PRINCIPALS}
         SELECT {LOCKED_NATIVE_ACL} FROM public.process_runs r
         JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
         WHERE r.id=$1 AND r.requester_user_id=$2 AND r.deleted_at IS NULL
           AND r.launcher_agent_id=$6 AND r.engine_code='galaris' AND r.status='success'
           AND d.deleted_at IS NULL AND d.code IS NOT NULL FOR SHARE OF r,d"
    ))).bind(run).bind(user).bind(rights.contains("AGENT_MANAGE_ALL"))
        .bind(None::<i32>).bind(rights.contains("PROCESS_ADMIN")).bind(agent)
        .fetch_optional(&mut **tx).await.map_err(super::storage)?;
    if allowed != Some(true) {
        return Ok(Vec::new());
    }
    Ok(selected(tx, agent, run, Some(files), 0, files.len() as i64)
        .await?.into_iter().map(|item| (item.uri, item.name)).collect())
}

async fn selected(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    files: Option<&[Uuid]>,
    offset: i64,
    limit: i64,
) -> Result<Vec<Attachment>, InferenceError> {
    super::runs::authorize(tx, agent, run).await?;
    let delegation = crate::app::services::process_administration_sql().replace("$1", "$5");
    let rows=sqlx::query_as::<_,Attachment>(sqlx::AssertSqlSafe(format!(
        r#"SELECT f.id,l.uri,f.name,f.media_type,f.size_bytes AS size,f.sha256 AS checksum,f.storage_key
           FROM public.process_run_files l JOIN public.files f ON f.id=l.file_id
           JOIN public.process_runs r ON r.id=l.run_id
           CROSS JOIN LATERAL ({delegation}) permission
           WHERE l.run_id=$1 AND ($2::uuid[] IS NULL OR f.id=ANY($2))
             AND (permission.delegated OR EXISTS (SELECT FROM public.file_agent_access rights
                  WHERE rights.file_id=f.id AND rights.agent_id=$5 AND rights.in_process))
             AND l.uri COLLATE "C"='galaris://processes/runs/'||l.run_id::text||'/attachments/'||f.id::text
             AND l.deleted_at IS NULL AND f.deleted_at IS NULL AND f.purged_at IS NULL
             AND f.backend='disk'
           ORDER BY l.position,l.created_at,l.id LIMIT $3 OFFSET $4 FOR SHARE OF l,f"#)))
        .bind(run).bind(files).bind(limit).bind(offset).bind(agent)
        .fetch_all(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if rows
        .iter()
        .any(|row| row.storage_key != storage::file_key(row.id))
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(rows)
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, run: Uuid, files: &[Uuid],
) -> Result<(), InferenceError> {
    let count = i64::try_from(files.len()).map_err(|_| InferenceError::Storage)?;
    let records = selected(tx, agent, run, Some(files), 0, count).await?;
    let ids = records.iter().map(|row| row.id).collect::<std::collections::BTreeSet<_>>();
    (ids.len() == files.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

pub(crate) async fn list(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    // The directory requests one extra row to establish its next cursor.
    if offset < 0 || limit < 1 {
        return Err(InferenceError::InvalidRequest(
            "Invalid Process attachment page.",
        ));
    }
    Ok(selected(tx, agent, run, None, offset, limit)
        .await?
        .into_iter()
        .map(Attachment::metadata)
        .collect())
}

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    file: Uuid,
    content: bool,
) -> Result<(Value, Option<Vec<u8>>), InferenceError> {
    let item = selected(tx, agent, run, Some(&[file]), 0, 1)
        .await?
        .pop()
        .ok_or(InferenceError::Forbidden)?;
    let bytes = if content {
        // The link and file remain share-locked during the verified disk read.
        let root = storage::configured_file_root().ok_or(InferenceError::Storage)?;
        Some(
            storage::read_immutable_file(tx, &root, file)
                .await
                .map_err(|error| match error {
                    storage::DiskError::Database(_) => InferenceError::Storage,
                    _ => InferenceError::Forbidden,
                })?,
        )
    } else {
        None
    };
    Ok((item.metadata(), bytes))
}

#[cfg(test)]
#[path = "../tests/resources/attachments/mod.rs"]
mod tests;
