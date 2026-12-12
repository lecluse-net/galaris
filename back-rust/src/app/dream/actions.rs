//! Foreground maintenance choices. Never infer ownership from a read grant.
use crate::{
    app::{document, file_share, messenger},
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(Deserialize)]
pub(super) struct Target {
    pub(super) agent_id: i32,
}

#[derive(FromRow)]
pub(super) struct Item {
    pub(super) node_kind: String,
    pub(super) source_managed: bool,
    pub(super) document_format: Option<String>,
    pub(super) descriptor: Option<Value>,
    owned: bool,
}

pub(super) fn media_actions(descriptor: &Value) -> Vec<&'static str> {
    let mime = descriptor["media_type"].as_str().unwrap_or_default();
    let name = descriptor["name"].as_str().unwrap_or_default();
    let suffix = std::path::Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let document = mime == "application/pdf"
        || matches!(
            suffix.as_str(),
            "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "pdf"
        );
    let audiovisual =
        mime.starts_with("image/") || mime.starts_with("video/") || mime.starts_with("audio/");
    let mut actions = vec![];
    if audiovisual
        || document
        || mime.starts_with("text/")
        || matches!(
            mime,
            "application/json"
                | "application/xml"
                | "application/xhtml+xml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/csv"
        )
    {
        actions.push("describe");
    }
    if document && !audiovisual {
        actions.push("read_document");
    }
    let normalized = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if normalized.starts_with("image/")
        || normalized.starts_with("video/")
        || normalized.starts_with("text/")
        || matches!(
            normalized.as_str(),
            "application/pdf"
                | "application/json"
                | "application/xml"
                | "application/javascript"
                | "model/gltf-binary"
                | "model/gltf+json"
                | "model/obj"
                | "application/x-wavefront-obj"
                | "model/stl"
                | "application/sla"
                | "model/x.stl"
                | "application/x-stl"
                | "model/ply"
                | "application/ply"
                | "application/x-ply"
        )
        || matches!(
            suffix.as_str(),
            "pdf"
                | "url"
                | "svg"
                | "doc"
                | "docx"
                | "odt"
                | "rtf"
                | "odg"
                | "odp"
                | "ppt"
                | "pptx"
                | "xls"
                | "xlsx"
                | "ods"
                | "glb"
                | "gltf"
                | "obj"
                | "stl"
                | "ply"
        )
    {
        actions.push("thumbnail");
    }
    actions
}

pub(super) async fn inspect(
    db: &mut PgConnection,
    state: &AppState,
    actor: &Actor,
    agent: i32,
    id: Uuid,
) -> Result<Item, ApiError> {
    if !authorize::check_any_in(&mut *db, actor, &["MEMORY_EDIT", "MEMORY_ADMIN"]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Memory editing required",
        ));
    }
    let global = authorize::check_any_in(&mut *db, actor, &["AGENT_MANAGE_ALL"]).await?;
    if !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3))")
        .bind(agent).bind(actor.user.id).bind(global).fetch_one(&mut *db).await?{
        return Err(ApiError::new(StatusCode::NOT_FOUND,"Agent not found"));
    }
    // Independent notes need no archive credentials, graph traversal or remote
    // providers. Recheck source markers before taking this fast path.
    let independent: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.memory_items m
         WHERE m.id=$1 AND m.owner_agent_id=$2 AND m.deleted_at IS NULL
           AND m.node_kind='memory' AND NOT m.source_managed
           AND NOT (m.metadata ?| ARRAY['evidence_validator','source_evidence'])
           AND NOT EXISTS (SELECT FROM public.memory_sources s
               WHERE s.item_id=m.id AND s.metadata ?| ARRAY['evidence_validator','source_evidence']))"
    ).bind(id).bind(agent).fetch_one(&mut *db).await?;
    if independent {
        return Ok(Item {
            node_kind: "memory".to_owned(),
            source_managed: false,
            document_format: None,
            descriptor: None,
            owned: true,
        });
    }
    let archives =
        messenger::archived_accounts(&mut *db, agent, state.encryption.as_deref(), &[]).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    let evidence = super::evidence_source_sql();
    let sql = include_str!("action_item.sql")
        .replace(
            "/* references */",
            &document::agent_browse_graph_references_sql(&evidence),
        )
        .replace("/* source */", &evidence);
    let item: Item = sqlx::query_as(&messenger::with_archive_accounts(&sql, "$4::jsonb"))
        .bind(agent)
        .bind(id)
        .bind(actor.user.id)
        .bind(json!(archives))
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Memory not found."))?;
    if item.node_kind == "attachment" && item.descriptor.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Attachment not found"));
    }
    if !item.owned {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            match item.node_kind.as_str() {
                "attachment" => "Attachment owner required",
                "folder" => "Folder owner required",
                _ => "Memory owner required",
            },
        ));
    }
    Ok(item)
}

#[derive(FromRow)]
pub(super) struct Entry {
    pub(super) location_id: Uuid,
    pub(super) binding_stamp: String,
    pub(super) source_version: Option<String>,
    pub(super) file_sha256: Option<String>,
    #[sqlx(flatten)]
    entry: file_share::CatalogueEntry,
    pub(super) descriptor: Value,
}

async fn files(
    db: &mut PgConnection,
    state: &AppState,
    agent: i32,
    id: Uuid,
    mail: bool,
    verified: &[messenger::VerifiedArchive],
) -> Result<Vec<Entry>, ApiError> {
    let archives =
        messenger::archived_accounts(&mut *db, agent, state.encryption.as_deref(), verified)
            .await?;
    let sql = format!(
        "WITH args AS (SELECT $2::uuid AS item,$3::integer,$4::integer,$7::jsonb)
        SELECT current_entry.*,e.descriptor,e.id AS location_id,e.source_version,e.file_sha256 FROM ({}) current_entry
        JOIN public.file_catalog_entries e ON e.id=current_entry.id CROSS JOIN args
        WHERE current_entry.node_id=args.item ORDER BY current_entry.id LIMIT 500",
        messenger::with_archive_accounts(file_share::catalogue_entries_sql(), "$7::jsonb")
    );
    Ok(sqlx::query_as(&sql)
        .bind(agent)
        .bind(id)
        .bind(0_i32)
        .bind(0_i32)
        .bind(mail)
        .bind(vec![id])
        .bind(json!(archives))
        .fetch_all(db)
        .await?)
}

pub(super) async fn available(
    State(state): State<AppState>,
    actor: Actor,
    Path(item): Path<String>,
    query: Result<Query<Target>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Dream action target",
        )
    };
    let Query(Target { agent_id: agent }) = query.map_err(|_| invalid())?;
    if agent < 1 {
        return Err(invalid());
    }
    let id = Uuid::parse_str(&item).map_err(|_| invalid())?;
    const READ: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY";
    let mut tx = state.pool.begin_with(READ).await?;
    let node = inspect(&mut tx, &state, &actor, agent, id).await?;
    let actions = match node.node_kind.as_str() {
        "memory" if !node.source_managed => vec!["findings"],
        "folder" => vec!["structure"],
        "document" if matches!(node.document_format.as_deref(), Some("html" | "text")) => {
            vec!["thumbnail", "structure"]
        }
        "document" => vec!["structure"],
        "attachment" => media_actions(
            &node
                .descriptor
                .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Attachment not found"))?,
        ),
        "file" => {
            tx.commit().await?;
            let actions = catalogue(&state, &actor, agent, id)
                .await?
                .map(|e| media_actions(&e.descriptor))
                .unwrap_or_default();
            return Ok(Json(json!({"actions":actions})));
        }
        _ => vec![],
    };
    tx.commit().await?;
    Ok(Json(json!({"actions":actions})))
}

pub(super) async fn catalogue(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    id: Uuid,
) -> Result<Option<Entry>, ApiError> {
    const READ: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY";
    let mut tx = state.pool.begin_with(READ).await?;
    inspect(&mut tx, state, actor, agent, id).await?;

    let mut mail = authorize::check_any_in(&mut *tx, actor, &["MAIL_ACCESS", "MAIL_EDIT"]).await?;
    let mut archives = Vec::new();
    let remote = messenger::remote_archives(&mut tx, agent).await?;
    if !remote.is_empty() && state.encryption.is_some() {
        let targets: Vec<(i32, i32, String)> = sqlx::query_as(&format!(
            "WITH args AS (SELECT $4::integer)
                     SELECT DISTINCT c.id,c.service_id,s.messenger_config->>'service'
                     FROM ({}) e JOIN public.connections c ON c.id=e.connection_id
                     JOIN public.services s ON s.id=c.service_id
                     WHERE e.node_id=$2 AND e.journal AND c.id=ANY($3::integer[])",
            file_share::catalogue_entries_sql()
        ))
        .bind(agent)
        .bind(id)
        .bind(remote)
        .bind(0_i32)
        .bind(mail)
        .bind(None::<Vec<Uuid>>)
        .fetch_all(&mut *tx)
        .await?;
        for (connection, service, protocol) in targets {
            tx.commit().await?;
            archives.extend(
                messenger::verify_archive(state, agent, connection, service, &protocol).await,
            );
            tx = state.pool.begin_with(READ).await?;
            inspect(&mut tx, state, actor, agent, id).await?;
            mail = authorize::check_any_in(&mut *tx, actor, &["MAIL_ACCESS", "MAIL_EDIT"]).await?;
        }
    }
    let candidates = files(&mut tx, state, agent, id, mail, &archives)
        .await?
        .into_iter()
        .map(|e| e.entry)
        .collect::<Vec<_>>();
    tx.commit().await?;
    let verified = file_share::probe_catalogue(
        &state.pool,
        state.encryption.as_deref(),
        agent,
        mail,
        &candidates,
        &archives,
    )
    .await
    .map_err(|error| match error {
        file_share::CatalogueProbeError::Database(error) => ApiError::from(error),
        file_share::CatalogueProbeError::Unavailable => {
            ApiError::new(StatusCode::BAD_GATEWAY, "Dream action failed")
        }
    })?;
    tx = state.pool.begin_with(READ).await?;
    let fresh = inspect(&mut tx, state, actor, agent, id).await?;
    if fresh.node_kind != "file" {
        return Err(ApiError::new(StatusCode::CONFLICT, "File source changed"));
    }
    let mail = authorize::check_any_in(&mut *tx, actor, &["MAIL_ACCESS", "MAIL_EDIT"]).await?;
    let result = files(&mut tx, state, agent, id, mail, &archives)
        .await?
        .into_iter()
        .find(|e| verified.contains(&e.entry));
    tx.commit().await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_file_operations_follow_the_source_descriptor() {
        assert_eq!(
            media_actions(&json!({"name":"sheet.XLSX"})),
            ["describe", "read_document", "thumbnail"]
        );
        assert_eq!(
            media_actions(&json!({"media_type":"audio/ogg"})),
            ["describe"]
        );
        assert_eq!(media_actions(&json!({"name":"mesh.glb"})), ["thumbnail"]);
        assert!(media_actions(&Value::Null).is_empty());
    }
}
