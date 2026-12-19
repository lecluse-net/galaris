//! Revalidate one known URI. A failed provider call is never evidence that a
//! file disappeared. Only an exact, confirmed miss may create a tombstone.
use super::super::{
    browser, connected,
    console_browser::{self, uri},
};
use super::{AppState, Facts, Scope, Uuid, Value, events};
use crate::app::{
    console::{ConsoleFiles, FileError},
    messenger,
};
use serde_json::json;
use sqlx::{FromRow, PgConnection};

#[cfg(test)]
mod tests;

#[derive(FromRow)]
struct Candidate {
    id: Uuid,
    uri: String,
    original: String,
    native_chat: bool,
    #[sqlx(flatten)]
    scope: Scope,
}

pub(super) async fn refresh(state: &AppState, engine: &events::Engine, only: Option<Uuid>) -> Result<bool, sqlx::Error> {
    // Keep an active probe out of parallel workers, but make an interrupted
    // request eligible again after the worker's 90-second deadline.
    let live = include_str!("../live_bindings.sql").replace("c.agent_id = $1 AND ", "");
    let sql=format!(
        "{live}, candidate AS (
            SELECT entry.id,entry.uri,entry.binding_stamp AS original,entry.runtime,
              live.connection_id,live.agent_id,live.service_code AS scheme,live.binding_stamp AS stamp,
              coalesce(live.service_code='chat' AND s.messenger_config->>'service'='internal'
                 AND entry.descriptor->'is_collection' IS DISTINCT FROM 'true'::jsonb,false) AS native_chat
            FROM public.file_catalog_entries entry
            JOIN public.connections c ON c.id=entry.connection_id AND c.active AND c.agent_id=entry.agent_id
            JOIN public.services s ON s.id=c.service_id
            JOIN live_bindings live ON live.connection_id=c.id
            WHERE entry.present AND ($1::uuid IS NULL OR entry.id=$1)
             AND (entry.checked_at IS NULL OR entry.checked_at<statement_timestamp()-interval '6 hours')
            ORDER BY coalesce(entry.checked_at,entry.last_seen_at),entry.id LIMIT 1
            FOR UPDATE OF entry SKIP LOCKED
        ) UPDATE public.file_catalog_entries e
          SET checked_at=statement_timestamp()-interval '6 hours'+interval '2 minutes'
          FROM candidate c WHERE e.id=c.id
          RETURNING c.*,statement_timestamp() AS started_at"
    );
    let Some(entry) = sqlx::query_as::<_, Candidate>(&sql)
        .bind(only)
        .fetch_optional(&state.pool)
        .await?
    else {
        return Ok(false);
    };
    let scope = &entry.scope;
    let rebind = scope.stamp != entry.original;
    let result = if !rebind || entry.native_chat {
        probe(state, scope, &entry.uri).await?
    } else {
        ResultKind::Unavailable
    };
    finish(state, engine, entry, result).await?;
    Ok(true)
}

async fn finish(
    state: &AppState,
    engine: &events::Engine,
    entry: Candidate,
    result: ResultKind,
) -> Result<(), sqlx::Error> {
    let scope = &entry.scope;
    let rebind = scope.stamp != entry.original;
    let mut tx = state.pool.begin().await?;
    let mut facts = Facts::default();
    if !matches!(result, ResultKind::Unavailable) && active(&mut tx, scope).await? {
        match result {
            ResultKind::Found(descriptor) if descriptor["uri"] == entry.uri => {
                if !rebind || rebind_chat(&mut tx, &entry, &descriptor).await? {
                    scope.observe(&mut tx, &descriptor, &mut facts).await?;
                }
            }
            ResultKind::Missing if !rebind => scope.delete(&mut tx, &entry.uri, &mut facts).await?,
            _ => {}
        }
    }
    let confirmed = sqlx::query(
        "UPDATE public.file_catalog_entries SET checked_at=clock_timestamp()
        WHERE id=$1 AND checked_at=$2::timestamptz-interval '6 hours'+interval '2 minutes'",
    )
    .bind(entry.id)
    .bind(scope.started_at)
    .execute(&mut *tx)
    .await?;
    if confirmed.rows_affected() != 1 {
        return tx.rollback().await;
    }
    let mut batch = events::Batch::new(Some(axum::Extension(engine.clone())));
    facts.record(&mut batch, Uuid::new_v4(), scope);
    batch.commit_worker(tx).await
}

async fn rebind_chat(
    db: &mut PgConnection,
    candidate: &Candidate,
    descriptor: &Value,
) -> Result<bool, sqlx::Error> {
    if !candidate.native_chat || descriptor["is_collection"] != false {
        return Ok(false);
    }
    let scope = &candidate.scope;
    // The attachment may have become private since the metadata read.
    let proof = messenger::agent_chat_attachment_sql().replace("$1", "$4");
    let changed = sqlx::query(&format!(
        "UPDATE public.file_catalog_entries e SET binding_stamp=$2
         WHERE e.id=$1 AND e.connection_id=$3 AND e.agent_id=$4 AND e.runtime=$5 AND e.present
           AND e.binding_stamp=$6 AND e.uri=$7 AND e.operation_started_at<=$8
           AND EXISTS(SELECT FROM (SELECT e.uri AS uri) source CROSS JOIN LATERAL ({proof}) p)
           AND NOT EXISTS(SELECT FROM public.file_catalog_entries other
              WHERE other.id<>e.id AND other.connection_id=e.connection_id
               AND other.runtime=e.runtime AND other.uri_key=e.uri_key
               AND (other.binding_stamp=$2 OR other.operation_started_at>e.operation_started_at))",
    ))
    .bind(candidate.id)
    .bind(&scope.stamp)
    .bind(scope.connection_id)
    .bind(scope.agent_id)
    .bind(&scope.runtime)
    .bind(&candidate.original)
    .bind(&candidate.uri)
    .bind(scope.started_at)
    .execute(db)
    .await?;
    Ok(changed.rows_affected() == 1)
}

async fn active(db: &mut PgConnection, scope: &Scope) -> Result<bool, sqlx::Error> {
    if !scope.lock(db).await? {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
         JOIN public.services s ON c.service_id=s.id
         WHERE c.id=$1 AND c.agent_id=$2 AND a.deleted_at IS NULL AND s.code=$3 AND c.active
         AND NOT EXISTS(SELECT FROM public.connections other WHERE other.agent_id=c.agent_id
            AND other.service_id=c.service_id AND other.active AND other.id<>c.id))",
    )
    .bind(scope.connection_id)
    .bind(scope.agent_id)
    .bind(&scope.scheme)
    .fetch_one(db)
    .await
}

enum ResultKind {
    Found(Value),
    Missing,
    Unavailable,
}

pub(super) async fn metadata(
    state: &AppState,
    scope: &Scope,
    uri: &str,
) -> Result<Option<Value>, sqlx::Error> {
    Ok(match probe(state, scope, uri).await? {
        ResultKind::Found(descriptor) if descriptor["uri"] == uri => Some(descriptor),
        _ => None,
    })
}

async fn probe(
    state: &AppState,
    scope: &Scope,
    reference: &str,
) -> Result<ResultKind, sqlx::Error> {
    use ResultKind::*;
    let Some((scheme, path)) = reference.split_once("://") else {
        return Ok(Unavailable);
    };
    if scheme != scope.scheme
        || reference.len() > 4096
        || path.contains('\\')
        || uri::relative_path(path).is_none()
    {
        return Ok(Unavailable);
    }
    let mut tx = state.pool.begin().await?;
    if !active(&mut tx, scope).await? {
        return Ok(Unavailable);
    }
    let key = state.encryption.as_deref();
    if scheme == "console" {
        let console = ConsoleFiles::open_for_agent(&mut tx, scope.agent_id, key, false).await?;
        tx.commit().await?;
        let Some((id, files, mode)) = console else {
            return Ok(Unavailable);
        };
        let Some(path) = uri::path(reference) else {
            return Ok(Unavailable);
        };
        if id != scope.connection_id || mode != "known_uris" {
            return Ok(Unavailable);
        }
        return Ok(match files.file_info(path, false, 0).await {
            Ok(entry) => Found(console_browser::descriptor(&entry)),
            Err(FileError::Missing) => Missing,
            Err(_) => Unavailable,
        });
    }
    let (service, kind): (i32, Option<String>) = sqlx::query_as(
        "SELECT s.id,s.messenger_config->>'service' FROM public.services s
         JOIN public.connections c ON c.service_id=s.id WHERE c.id=$1",
    )
    .bind(scope.connection_id)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(kind) = kind.as_deref()
        && let Some(file) = attachment(path)
    {
        tx.commit().await?;
        return journal(state, scope, reference, service, kind, file).await;
    }
    let bind = include_str!("../connected_binding.sql").replace("/* metadata only */", ",'affine'");
    let allowed: bool = sqlx::query_scalar(&format!(
        "SELECT EXISTS(SELECT FROM (SELECT $2::text AS uri,$3::text AS scheme) source
        CROSS JOIN LATERAL ({bind}) b WHERE b.connection_id=$4 AND b.stamp=$5)"
    ))
    .bind(scope.agent_id)
    .bind(reference)
    .bind(scheme)
    .bind(scope.connection_id)
    .bind(&scope.stamp)
    .fetch_one(&mut *tx)
    .await?;
    if !allowed {
        return Ok(Unavailable);
    }
    let client =
        connected::account(&mut tx, scope.agent_id, scope.connection_id, scheme, key).await?;
    tx.commit().await?;
    let Some(client) = client else {
        return Ok(Unavailable);
    };
    #[cfg(target_os = "linux")]
    if let connected::Transport::Affine(blobs) = &client {
        return Ok(browser::playback::affine_descriptor(blobs, path, reference)
            .await
            .map(Found)
            .unwrap_or(Unavailable));
    }
    // Browser transports deliberately collapse forbidden and absent resources.
    Ok(match client.browse(path, false).await {
        Ok(entries) if entries.len() == 1 => {
            Found(browser::connected_descriptor(scheme, &entries[0]))
        }
        _ => Unavailable,
    })
}

fn attachment(path: &str) -> Option<Uuid> {
    let (room, key) = path.split_once('/')?;
    let id = Uuid::parse_str(key).ok()?;
    (!room.is_empty() && key == id.to_string()).then_some(id)
}

async fn journal(
    state: &AppState,
    scope: &Scope,
    reference: &str,
    service: i32,
    kind: &str,
    file: Uuid,
) -> Result<ResultKind, sqlx::Error> {
    let verified =
        messenger::verify_archive(state, scope.agent_id, scope.connection_id, service, kind).await;
    let mut tx = state.pool.begin().await?;
    if !active(&mut tx, scope).await? {
        return Ok(ResultKind::Unavailable);
    }
    let accounts = if scope.scheme == "chat" {
        vec![]
    } else {
        messenger::archived_accounts(
            &mut tx,
            scope.agent_id,
            state.encryption.as_deref(),
            verified.as_slice(),
        )
        .await?
    };
    let proof =
        messenger::with_archive_accounts(&messenger::catalogue_attachment_sql(), "$5::jsonb");
    let row:Option<(String,String,Option<i64>)>=sqlx::query_as(&format!(
        "SELECT coalesce(stored.name,f.name),coalesce(nullif(f.mime_type,''),'application/octet-stream'),f.size_bytes
         FROM (SELECT $2::text AS uri) entry
         CROSS JOIN (SELECT $3::integer AS connection_id,$4::text AS service_code) binding
         JOIN public.messenger_files f ON f.connection_id=binding.connection_id AND f.id=$6
         LEFT JOIN public.files stored ON stored.id=f.id
         WHERE f.deleted_at IS NULL AND ({proof}) FOR SHARE OF f"
    )).bind(scope.agent_id).bind(reference).bind(scope.connection_id).bind(&scope.scheme).bind(json!(accounts))
        .bind(file).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    Ok(match row {
        Some((name, mime, size)) => {
            ResultKind::Found(json!({"uri":reference,"name":name,"entry_name":file,
            "media_type":mime,"size":size,"is_collection":false,"metadata":{},
            "capabilities":["copy","info","list","read","search","write"]}))
        }
        None => ResultKind::Unavailable,
    })
}
