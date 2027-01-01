//! An attachment is a resource of its native run. Neither a known file UUID
//! nor the source URI stored on an import grants access to the underlying file.

use crate::{app::process::capabilities::CapabilityError, core::storage};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

use crate::app::process::capabilities::files::{Attachment, SELECT};

impl Attachment {
    fn metadata(self) -> Value {
        json!({"uri":self.uri,"name":self.name,"size":self.size,
            "media_type":self.media_type,"checksum":self.checksum})
    }
}

/// A Chat result can name an attachment only while both the launching agent
/// and the original human participant can still read this exact run.
pub async fn reply_names(
    tx: &mut Tx<'_>,
    run: Uuid,
    agent: i32,
    user: i32,
    files: &[Uuid],
) -> Result<Vec<(String, String)>, CapabilityError> {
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
) -> Result<Vec<Attachment>, CapabilityError> {
    super::runs::authorize(tx, agent, run).await?;
    let access = crate::app::process::capabilities::visibility(tx, Some(agent)).await.map_err(super::storage)?;
    SELECT.emit((tx, agent, run, files, offset, limit, access.launchers))
        .await.map_err(|_| CapabilityError::Storage)?
}

pub async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, run: Uuid, files: &[Uuid],
) -> Result<(), CapabilityError> {
    let count = i64::try_from(files.len()).map_err(|_| CapabilityError::Storage)?;
    let records = selected(tx, agent, run, Some(files), 0, count).await?;
    let ids = records.iter().map(|row| row.id).collect::<std::collections::BTreeSet<_>>();
    (ids.len() == files.len()).then_some(()).ok_or(CapabilityError::Forbidden)
}

pub async fn list(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, CapabilityError> {
    // The directory requests one extra row to establish its next cursor.
    if offset < 0 || limit < 1 {
        return Err(CapabilityError::InvalidRequest(
            "Invalid Process attachment page.",
        ));
    }
    Ok(selected(tx, agent, run, None, offset, limit)
        .await?
        .into_iter()
        .map(Attachment::metadata)
        .collect())
}

pub async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    file: Uuid,
    content: bool,
) -> Result<(Value, Option<Vec<u8>>), CapabilityError> {
    let item = selected(tx, agent, run, Some(&[file]), 0, 1)
        .await?
        .pop()
        .ok_or(CapabilityError::Forbidden)?;
    let bytes = if content {
        // The link and file remain share-locked during the verified disk read.
        let root = storage::configured_file_root().ok_or(CapabilityError::Storage)?;
        Some(
            storage::read_immutable_file(tx, &root, file)
                .await
                .map_err(|error| match error {
                    storage::DiskError::Database(_) => CapabilityError::Storage,
                    _ => CapabilityError::Forbidden,
                })?,
        )
    } else {
        None
    };
    Ok((item.metadata(), bytes))
}

#[cfg(all(test, galaris_server))]
#[path = "../tests/resources/attachments/mod.rs"]
mod tests;
