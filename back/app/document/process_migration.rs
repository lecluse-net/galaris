//! Read and freeze Document-owned BPMN sources before a Process transfer.

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_storage::legacy_read::{native_resource_id, read_managed_text, read_native_text};
use serde::Serialize;
use sha2::{Digest, Sha256};

const OPAQUE_STORAGE: &str =
    "Legacy BPMN Document pointer requires compatibility storage resolution";
const AMBIGUOUS_TEXT: &str = "Ambiguous text behind a legacy BPMN Document pointer";
const AMBIGUOUS_FILE: &str = "Ambiguous file behind a legacy BPMN Document pointer";
const WRONG_CONTENT: &str = "Legacy BPMN Document bytes do not match the recorded revision digest";

pub fn needs_compatibility_storage(error: &str) -> bool {
    matches!(error, OPAQUE_STORAGE | AMBIGUOUS_TEXT | AMBIGUOUS_FILE)
}

#[derive(Serialize)]
pub struct LegacyProcessExport {
    pub source: LegacyProcessSource,
    pub proof_sha256: String,
}

#[derive(Serialize)]
pub struct LegacyProcessSource {
    pub id: String,
    pub title: String,
    pub body: LegacyProcessBody,
    pub revision: i32,
    pub lock_version: i32,
    pub owner_agent_id: Option<i32>,
    pub owner_user_id: Option<i32>,
    pub deleted_at: Option<String>,
    pub sharing: LegacyProcessSharing,
    pub revisions: Vec<LegacyProcessRevision>,
}

#[derive(Serialize)]
pub struct LegacyProcessBody {
    pub resource_id: String,
    pub file_id: Option<String>,
    pub content: String,
    pub content_sha256: String,
}

#[derive(Serialize)]
pub struct LegacyProcessSharing {
    pub share_id: String,
    pub revision: i32,
    pub global_access: i32,
    pub group_access: i32,
    pub grants: Vec<LegacyProcessGrant>,
}

#[derive(Serialize)]
pub struct LegacyProcessGrant {
    pub id: String,
    pub agent_id: Option<i32>,
    pub user_id: Option<i32>,
    pub team_id: Option<i32>,
    pub can_write: bool,
}

#[derive(Serialize)]
pub struct LegacyProcessRevision {
    pub id: String,
    pub revision: i32,
    pub body: LegacyProcessBody,
    pub author_agent_id: Option<i32>,
    pub created_at: String,
}

const SOURCE: &str = "
    SELECT id::text, title, provider_code, document_format, resource_id, file_id::text, content_hash, revision, lock_version,
           owner_agent_id, owner_user_id,
           to_char(deleted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS deleted_at,
           share_id::text, share_kind, visibility
    FROM public.documents WHERE id = $1::text::uuid FOR UPDATE";

const REVISIONS: &str = "
    SELECT id::text, revision, provider_code, resource_id, file_id::text, content_hash, author_agent_id,
           to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS created_at
    FROM public.document_revisions WHERE document_id = $1::text::uuid ORDER BY revision FOR SHARE";

// Match the native provider's Document reader precedence. The Python lookup
// picks one row within each tier. When pointers collide, only the digest on
// the locked owning Document or revision can identify the authoritative bytes.
const INLINE: [&str; 3] = [
    "SELECT content FROM public.documents WHERE provider_code='native' AND resource_id=$1 FOR SHARE",
    "SELECT content FROM public.document_revisions WHERE provider_code='native' AND resource_id=$1 FOR SHARE",
    "SELECT summary_content FROM public.documents
        WHERE summary_provider_code='native' AND summary_resource_id=$1 FOR SHARE",
];

const MANAGED: [&str; 2] = [
    "SELECT file_id::text FROM public.documents
        WHERE provider_code='native' AND resource_id=$1 AND storage_kind='file' FOR SHARE",
    "SELECT file_id::text FROM public.document_revisions
        WHERE provider_code='native' AND resource_id=$1 AND storage_kind='file' FOR SHARE",
];

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// A caller may use this only for the explicit File FK from its locked owner
// row. An archived revision may still own a soft-deleted, unpurged File.
async fn read_owned_managed_text(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    file_id: &str,
    expected_hash: &str,
) -> Result<String, String> {
    let size: i64 = query_scalar(
        "SELECT size_bytes FROM public.files WHERE id=$1::text::uuid
           AND backend='disk' AND purged_at IS NULL AND sha256=$2
           AND storage_key=left(id::text,2)||'/'||substr(id::text,3,2)||'/'||id::text
         FOR SHARE",
    )
    .bind(file_id)
    .bind(expected_hash)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "lock owned BPMN File registration", &error))?
    .ok_or("Owned BPMN File registration does not match its stored content proof")?;
    let text = read_managed_text(file_id)?;
    if text.len() as i64 != size {
        return Err("Owned BPMN File size does not match the retained registration".into());
    }
    Ok(text)
}

async fn load_body(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    pointer: String,
    owned_file_id: Option<String>,
    expected_hash: &str,
) -> Result<LegacyProcessBody, String> {
    // The Native provider validates the pointer before even an inline lookup.
    let native = native_resource_id(&pointer)?;
    let mut resolved = None;
    for sql in INLINE {
        let rows: Vec<Option<String>> = query_scalar(sql)
            .bind(&pointer)
            .fetch_all(&mut **tx)
            .await
            .map_err(|error| {
                sql_diagnostic(database, "lock legacy Document text evidence", &error)
            })?;
        if let Some(first) = rows.first() {
            if rows.iter().any(|other| other != first) {
                let mut matching = rows.into_iter().flatten()
                    .filter(|text| digest(text.as_bytes()) == expected_hash);
                let chosen = matching.next().ok_or(AMBIGUOUS_TEXT)?;
                if matching.any(|other| other != chosen) {
                    return Err(AMBIGUOUS_TEXT.into());
                }
                resolved = Some(chosen);
                break;
            }
            if first.is_some() {
                resolved = rows.into_iter().next().flatten();
                break;
            }
        }
    }
    let (content, file_id) = if let Some(content) = resolved {
        (content, None)
    } else if let Some(file) = owned_file_id {
        // The locked Document/revision FK is stronger than a shared legacy
        // pointer. Verify and open only that managed file, never a peer file.
        let content = read_owned_managed_text(tx, database, &file, expected_hash).await?;
        (content, Some(file))
    } else {
        let mut files = Vec::<String>::new();
        for sql in MANAGED {
            files.extend(
                query_scalar::<_, String>(sql)
                    .bind(&pointer)
                    .fetch_all(&mut **tx)
                    .await
                    .map_err(|error| {
                        sql_diagnostic(database, "lock legacy Document file evidence", &error)
                    })?,
            );
        }
        match files.first() {
            Some(file) => {
                if files.iter().any(|other| other != file) {
                    return Err(AMBIGUOUS_FILE.into());
                }
                // A proven Document-owned managed file precedes any other owner
                // reader or opaque-pointer disk fallback in the legacy composition.
                (read_managed_text(file)?, Some(file.clone()))
            }
            None => {
                // On an old database the UUID may refer straight to the
                // original mounted store, without a managed file row. The
                // digest from the locked owner row distinguishes that file
                // from an unrelated resource with a reused pointer.
                let bytes = read_native_text(&native).map_err(|error| {
                    if error == "Stored text resource is missing" { OPAQUE_STORAGE.to_owned() } else { error }
                })?;
                (bytes, None)
            }
        }
    };
    let content_sha256 = digest(content.as_bytes());
    if content_sha256 != expected_hash {
        return Err(WRONG_CONTENT.into());
    }
    Ok(LegacyProcessBody {
        resource_id: pointer,
        file_id,
        content_sha256,
        content,
    })
}

/// Lock a Document's exact source versions and direct sharing authority in
/// the calling transaction. This is a private migration port, not a document
/// read authorization decision. Callers must already hold the owning Process
/// binding and must not retire the source on the strength of the hash alone.
pub async fn export_legacy_process_source(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    identity: &str,
) -> Result<LegacyProcessExport, String> {
    let decode = |error| sql_diagnostic(database, "decode legacy BPMN Document evidence", &error);
    let row = query(SOURCE)
        .bind(identity)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "lock legacy BPMN Document", &error))?
        .ok_or("Process transfer requires a native BPMN source")?;
    if row.try_get::<&str, _>("document_format").map_err(decode)? != "process"
        || row.try_get::<&str, _>("provider_code").map_err(decode)? != "native"
    {
        return Err("Process transfer requires a native BPMN source".into());
    }
    let share_id: String = row.try_get("share_id").map_err(decode)?;
    let share_kind: &str = row.try_get("share_kind").map_err(decode)?;
    let share = query(
        "SELECT revision, global_access, group_access FROM public.share_configs
        WHERE id=$1::text::uuid AND resource_kind=$2 FOR UPDATE",
    )
    .bind(&share_id)
    .bind(share_kind)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "lock legacy BPMN Document authority", &error))?
    .ok_or("Legacy BPMN Document has no bound sharing authority")?;
    let grants = query(
        "SELECT id::text, agent_id, user_id, team_id, can_write FROM public.share_grants
        WHERE share_id=$1::text::uuid ORDER BY id FOR SHARE",
    )
    .bind(&share_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "lock legacy BPMN Document direct grants", &error))?;
    let grants = grants
        .into_iter()
        .map(|grant| {
            Ok(LegacyProcessGrant {
                id: grant.try_get("id")?,
                agent_id: grant.try_get("agent_id")?,
                user_id: grant.try_get("user_id")?,
                team_id: grant.try_get("team_id")?,
                can_write: grant.try_get("can_write")?,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(decode)?;
    let global_access: i32 = share.try_get("global_access").map_err(decode)?;
    let legacy_public = row.try_get::<&str, _>("visibility").map_err(decode)? == "public";
    let sharing = LegacyProcessSharing {
        share_id,
        revision: share.try_get("revision").map_err(decode)?,
        global_access: if global_access == 0 && legacy_public {
            1
        } else {
            global_access
        },
        group_access: share.try_get("group_access").map_err(decode)?,
        grants,
    };

    let id: String = row.try_get("id").map_err(decode)?;
    let mut revisions = Vec::new();
    for item in query(REVISIONS)
        .bind(&id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|error| sql_diagnostic(database, "lock legacy BPMN Document revisions", &error))?
    {
        if item.try_get::<&str, _>("provider_code").map_err(decode)? != "native" {
            return Err("Process transfer never downloads external revisions".into());
        }
        revisions.push(LegacyProcessRevision {
            id: item.try_get("id").map_err(decode)?,
            revision: item.try_get("revision").map_err(decode)?,
            body: load_body(tx, database, item.try_get("resource_id").map_err(decode)?,
                item.try_get("file_id").map_err(decode)?,
                item.try_get("content_hash").map_err(decode)?).await?,
            author_agent_id: item.try_get("author_agent_id").map_err(decode)?,
            created_at: item.try_get("created_at").map_err(decode)?,
        });
    }
    let source = LegacyProcessSource {
        id,
        title: row.try_get("title").map_err(decode)?,
        body: load_body(tx, database, row.try_get("resource_id").map_err(decode)?,
            row.try_get("file_id").map_err(decode)?,
            row.try_get("content_hash").map_err(decode)?).await?,
        revision: row.try_get("revision").map_err(decode)?,
        lock_version: row.try_get("lock_version").map_err(decode)?,
        owner_agent_id: row.try_get("owner_agent_id").map_err(decode)?,
        owner_user_id: row.try_get("owner_user_id").map_err(decode)?,
        deleted_at: row.try_get("deleted_at").map_err(decode)?,
        sharing,
        revisions,
    };
    let evidence = serde_json::to_vec(&source)
        .map_err(|_| "Could not fingerprint legacy BPMN Document evidence")?;
    Ok(LegacyProcessExport {
        source,
        proof_sha256: digest(evidence),
    })
}

/// Retire the proven source without changing its bytes, history or policy.
/// The caller still owns the locked Process binding and compiled replacement;
/// this check cannot establish a migration's authorization on its own.
pub async fn archive_exported_process_source(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    expected: &LegacyProcessExport,
) -> Result<(), String> {
    let current = export_legacy_process_source(tx, database, &expected.source.id).await?;
    if current.proof_sha256 != expected.proof_sha256 {
        return Err("Legacy BPMN Document content or authority changed before archive".into());
    }
    if current.source.deleted_at.is_none() {
        // Archiving is a Document edit under the existing optimistic-lock
        // contract. The Process inherited the pre-archive version.
        let archive = query(
            "UPDATE public.documents SET deleted_at=now(), deleted_by=NULL,
                   updated_at=coalesce(updated_at, now()), lock_version=lock_version+1
               WHERE id=$1::text::uuid AND deleted_at IS NULL AND lock_version=$2",
        )
        .bind(&current.source.id)
        .bind(current.source.lock_version)
        .execute(&mut **tx)
        .await
        .map_err(|error| {
            sql_diagnostic(database, "archive verified legacy BPMN Document", &error)
        })?;
        if archive.rows_affected() != 1 {
            return Err("Legacy BPMN Document archive lost the verified revision".into());
        }
    }
    Ok(())
}
