//! Create only the generic SKILL.md admitted by a Service-generation Work.
//! Work owns the grant for the exact target. Skills owns live delegation,
//! package validation, publication and the assignment matrix.
use crate::app::{
    harness::contracts::InferenceError,
    services::native_capabilities::local_management_scope,
    skill::{archives::Files, change::files::Pending, metadata, runtime, service, storage},
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};

type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Service SKILL.md");
const DENIED: InferenceError = InferenceError::Forbidden;
fn db(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

fn service_code(path: &str) -> Result<&str, InferenceError> {
    path.strip_prefix("galaris://skill/")
        .and_then(|code| code.strip_suffix("/SKILL.md"))
        .filter(|code| {
            code.starts_with("service-") && storage::valid_code(code) && !storage::system(code)
        })
        .ok_or(DENIED)
}

fn receipt(path: &str, size: usize) -> Value {
    json!({"indexing_status":"excluded","uri":path,"operation":"create","state":"created",
        "revision":1,"size":size,"source_uri":null,"lock_version":null,"name":null})
}

pub(crate) async fn authorize_service_skill(
    tx: &mut Tx<'_>,
    agent: i32,
) -> Result<i32, InferenceError> {
    let connections: Vec<i32> = sqlx::query_scalar(
        "SELECT c.id FROM public.agents a
         JOIN public.connections c ON c.agent_id=a.id AND c.active
         JOIN public.services s ON s.id=c.service_id AND s.code='skills'
         WHERE a.id=$1 AND a.deleted_at IS NULL
         ORDER BY c.id LIMIT 2 FOR SHARE OF a,c,s",
    )
    .bind(agent)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    let [connection] = connections.as_slice() else {
        return Err(DENIED);
    };
    if local_management_scope(tx, *connection).await?.as_deref() != Some("all") {
        return Err(DENIED);
    }
    Ok(*connection)
}

pub(crate) fn validate_service_skill(path: &str, content: &[u8]) -> Result<(), InferenceError> {
    let code = service_code(path)?;
    validate_markdown(code, content)
}

fn validate_markdown(code: &str, content: &[u8]) -> Result<(), InferenceError> {
    if content.len() as u64 > storage::MAX_UPLOAD || content.contains(&0) {
        return Err(INVALID);
    }
    let text = std::str::from_utf8(content).map_err(|_| INVALID)?;
    metadata::from_markdown(text, Some(code)).map_err(|_| INVALID)?;
    Ok(())
}

/// The returned guard follows the same commit/rollback path as MCP mutations.
/// An existing package (including one only present on disk) is never replaced.
pub(crate) async fn stage_service_skill(
    tx: &mut Tx<'_>,
    agent: i32,
    path: &str,
    content: &[u8],
) -> Result<(Value, Option<Pending>), InferenceError> {
    let code = service_code(path)?;
    if !service::try_lock_agent_assignment_catalogue(tx)
        .await
        .map_err(db)?
    {
        return Err(DENIED);
    }
    authorize_service_skill(tx, agent).await?;
    if service::existing_code(tx, code)
        .await
        .map_err(db)?
        .is_some()
    {
        return Ok((Value::Null, None));
    }
    if content.len() as u64 > storage::MAX_UPLOAD {
        return Err(INVALID);
    }
    let library = runtime::runtime_library();
    let name = code.to_owned();
    let bytes = content.to_vec();
    let change = tokio::task::spawn_blocking(move || {
        validate_markdown(&name, &bytes)?;
        library
            .publish(
                &name,
                None,
                Files::from([("SKILL.md".to_owned(), bytes)]),
                false,
            )
            .map(Some)
            .or_else(|error| match error {
                storage::Error::Conflict(_) => Ok(None),
                storage::Error::Invalid(_) => Err(INVALID),
                _ => Err(InferenceError::Storage),
            })
    })
    .await
    .map_err(|_| InferenceError::Storage)??;
    let Some(change) = change else {
        return Ok((Value::Null, None));
    };
    let id = sqlx::query_scalar(
        "INSERT INTO public.skills(code,label,creator_agent_id)
         VALUES($1,$1,$2) RETURNING id",
    )
    .bind(code)
    .bind(agent)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    service::ensure_shared_assignments(tx, id)
        .await
        .map_err(db)?;
    Ok((receipt(path, content.len()), Some(Pending::package(change))))
}

/// Replay succeeds only while the generated package and its bytes are current.
pub(crate) async fn verify_service_skill(
    tx: &mut Tx<'_>,
    agent: i32,
    path: &str,
    content: &[u8],
    saved: &Value,
) -> Result<(), InferenceError> {
    let code = service_code(path)?;
    if content.len() as u64 > storage::MAX_UPLOAD
        || &receipt(path, content.len()) != saved
        || !service::try_read_catalogue(tx).await.map_err(db)?
    {
        return Err(DENIED);
    }
    authorize_service_skill(tx, agent).await?;
    sqlx::query(
        "SELECT id FROM public.skills WHERE code=$1 AND owner_agent_id IS NULL
        AND creator_agent_id=$2 AND revision=1 AND NOT system AND deleted_at IS NULL FOR SHARE",
    )
    .bind(code)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(DENIED)?;
    let library = runtime::runtime_library();
    let code = code.to_owned();
    let bytes = tokio::task::spawn_blocking(move || {
        library
            .package(&code, None)?
            .read_limit("SKILL.md", storage::MAX_UPLOAD)
    })
    .await
    .map_err(|_| InferenceError::Storage)?
    .map_err(|_| DENIED)?;
    if bytes != content {
        return Err(DENIED);
    }
    Ok(())
}
