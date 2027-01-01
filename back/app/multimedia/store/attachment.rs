//! A recovery URI grants no rights. Resolve the attachment as the generation's
//! agent and verify its physical bytes before discarding the durable output.
use super::RepairError;
use crate::{
    app::{document, file_share, messenger},
    core::http::AppState,
    core::storage::{DiskError, DiskIdentity, configured_file_root, file_key},
};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

fn disk_error(error: DiskError) -> RepairError {
    match error {
        DiskError::Database(error) => RepairError::Database(error),
        DiskError::Mismatch => RepairError::Conflict,
        _ => RepairError::Unavailable,
    }
}

pub(super) async fn verify(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    uri: &str,
    size: i32,
    digest: [u8; 32],
) -> Result<(), RepairError> {
    if let Some(id) = file_share::managed::file_id(uri) {
        return managed(tx, agent, id, size, digest).await;
    }
    let source = if uri.starts_with("document://") || uri.starts_with("data://") {
        // Evidence-dependent documents need an independent live proof. Do not
        // read an attachment solely on the strength of the parent's ACL.
        format!(
            "WITH document_refs AS ({})
             SELECT attachment.file_id FROM ({}) attachment
             WHERE attachment.decision = 1",
            document::agent_browse_graph_references_sql("SELECT 0 AS decision"),
            document::agent_media_source_sql(),
        )
    } else if uri.starts_with("chat://") {
        messenger::agent_chat_attachment_sql().to_owned()
    } else if uri.starts_with("galaris://processes/runs/") {
        file_share::process_directory::agent_attachment_sql()
    } else {
        return Err(RepairError::Conflict);
    };
    // Keep legacy Chat filenames out of constant folding of guarded UUID casts.
    let sql = format!(
        "WITH requested AS MATERIALIZED (SELECT $2::text AS uri, $3::text AS digest)
         SELECT f.id, f.storage_key
         FROM requested source
         CROSS JOIN LATERAL ({source}) proof
         JOIN public.files f ON f.id = proof.file_id
         WHERE f.backend = 'disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
           AND f.sha256 = source.digest AND f.size_bytes = $4
         FOR SHARE OF f"
    );
    let lookup = || {
        sqlx::query_as::<_, (Uuid, String)>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(agent)
            .bind(uri)
            .bind(hex::encode(digest))
            .bind(i64::from(size))
    };
    let (id, key) = lookup()
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(RepairError::Conflict)?;
    if key != file_key(id) {
        return Err(RepairError::Conflict);
    }
    verify_disk(tx, id, size, digest).await?;
    if lookup().fetch_optional(&mut **tx).await? != Some((id, key)) {
        return Err(RepairError::Conflict);
    }
    Ok(())
}

async fn verify_disk(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    size: i32,
    digest: [u8; 32],
) -> Result<(), RepairError> {
    let root = configured_file_root().ok_or(RepairError::Unavailable)?;
    let disk = DiskIdentity::select(&mut **tx, &root)
        .await
        .map_err(disk_error)?;
    if !disk
        .verify(id, size as usize, digest)
        .await
        .map_err(disk_error)?
    {
        return Err(RepairError::Conflict);
    }
    Ok(())
}

// A file URI may be readable through a live alias without an ownership row.
// Verify the descriptor returned by File Share instead of reopening the path.
async fn managed(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    id: Uuid,
    size: i32,
    digest: [u8; 32],
) -> Result<(), RepairError> {
    use sha2::{Digest, Sha256};
    use subtle::ConstantTimeEq;
    use tokio::io::AsyncReadExt;
    let root = configured_file_root().ok_or(RepairError::Unavailable)?;
    let failure = |error: crate::core::http::ApiError| {
        if error.status().is_server_error() {
            RepairError::Unavailable
        } else {
            RepairError::Conflict
        }
    };
    let file = file_share::open_managed_file(tx, &root, agent, id)
        .await
        .map_err(failure)?;
    if file.size != size as u64 || file.sha256 != hex::encode(digest) {
        return Err(RepairError::Conflict);
    }
    let mut source = file.file.take(file.size + 1);
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = source
            .read(&mut buffer)
            .await
            .map_err(|_| RepairError::Unavailable)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if source.limit() != 1 || !bool::from(digest.as_slice().ct_eq(&hash.finalize()[..])) {
        return Err(RepairError::Conflict);
    }
    let current = file_share::open_managed_file(tx, &root, agent, id)
        .await
        .map_err(failure)?;
    if current.size != file.size || current.sha256 != file.sha256 {
        return Err(RepairError::Conflict);
    }
    Ok(())
}

/// Return false only for references that were not matched to a journal entry.
/// A denied journal proof must not fall through to a different transport.
pub(super) async fn journal(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    agent: i32,
    uri: &str,
    size: i32,
    digest: [u8; 32],
) -> Result<bool, RepairError> {
    let Some((_, suffix)) = uri.rsplit_once('/') else {
        return Ok(false);
    };
    let Ok(id) = Uuid::parse_str(suffix) else {
        return Ok(false);
    };
    if suffix != id.to_string() {
        return Ok(false);
    }
    // Bind the room, connection and attachment *before* any remote identity check.
    let selection=format!(
        "SELECT live.connection_id,live.service_id,s.messenger_config->>'service'
         FROM public.messenger_message_files a
         CROSS JOIN LATERAL (
           SELECT jsonb_build_object('kind','attachment','message_id',a.message_id,'uri',$2::text) AS value
         ) part
         CROSS JOIN LATERAL ({}) live
         JOIN public.services s ON s.id=live.service_id
         WHERE a.file_id=$3 AND live.attached AND s.messenger_config->>'service' IS NOT NULL
           AND nullif(s.mail_config,'null'::jsonb) IS NULL
           AND nullif(s.file_share_config,'null'::jsonb) IS NULL
         LIMIT 1", messenger::conversation_evidence_part_sql());
    let Some((connection, service, protocol)) = sqlx::query_as::<_, (i32, i32, String)>(sqlx::AssertSqlSafe(selection.as_str()))
        .bind(agent)
        .bind(uri)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(false);
    };
    let verified = if matches!(protocol.as_str(), "whatsapp" | "telegram") {
        if !messenger::remote_archives(tx, agent)
            .await?
            .contains(&connection)
        {
            return Err(RepairError::Conflict);
        }
        Some(
            messenger::verify_archive(state, agent, connection, service, &protocol)
                .await
                .ok_or(RepairError::Unavailable)?,
        )
    } else {
        None
    };
    let sql=format!(
        "SELECT f.storage_key FROM public.files f
         CROSS JOIN (SELECT $2::text AS uri) entry
         CROSS JOIN (SELECT $3::integer AS connection_id,split_part($2,'://',1) AS service_code) binding
         WHERE f.id=$4 AND f.backend='disk' AND f.deleted_at IS NULL AND f.purged_at IS NULL
           AND f.sha256=$5 AND f.size_bytes=$6 AND ({}) FOR SHARE OF f",
        messenger::with_archive_accounts(&messenger::catalogue_attachment_sql(),"$7::jsonb"));
    // Re-evaluate the exact room and credentials at the point of acceptance.
    for pass in 0..2 {
        let accounts = messenger::archived_accounts(
            tx,
            agent,
            state.encryption.as_deref(),
            verified.as_slice(),
        )
        .await?;
        let key = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(agent)
            .bind(uri)
            .bind(connection)
            .bind(id)
            .bind(hex::encode(digest))
            .bind(i64::from(size))
            .bind(serde_json::json!(accounts))
            .fetch_optional(&mut **tx)
            .await?;
        if key != Some(file_key(id)) {
            return Err(RepairError::Conflict);
        }
        if pass == 0 {
            verify_disk(tx, id, size, digest).await?;
        }
    }
    Ok(true)
}
