//! Foreground maintenance choices. Never infer ownership from a read grant.
use crate::{
    app::{
        agent, document,
        file_share::{self, CatalogueLocation as Entry},
        memory, messenger,
    },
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
use std::sync::LazyLock;
use uuid::Uuid;

#[derive(Deserialize)]
pub(super) struct Target {
    pub(super) agent_id: i32,
}

#[derive(FromRow)]
pub(super) struct Item {
    pub(super) node_kind: String,
    pub(super) source_managed: bool,
    pub(super) revision: i32,
    pub(super) document_format: Option<String>,
    pub(super) descriptor: Option<Value>,
    owned: bool,
}

pub(super) fn media_actions(descriptor: &Value) -> Vec<&'static str> {
    let normalized = descriptor["media_type"]
        .as_str()
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let mime = normalized.as_str();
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

const READ: &str = "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY";

// Valid only for the same read snapshot as the item's source checks.
struct CatalogueAccess {
    mail: bool,
    local_archives: Vec<i32>,
}

async fn inspect(
    db: &mut PgConnection,
    state: &AppState,
    actor: &Actor,
    agent: i32,
    id: Uuid,
) -> Result<(Item, CatalogueAccess), ApiError> {
    let grants = authorize::granted_codes_in(
        &mut *db,
        actor,
        &[
            "MEMORY_EDIT",
            "MEMORY_ADMIN",
            "AGENT_MANAGE_ALL",
            "MAIL_ACCESS",
            "MAIL_EDIT",
        ],
    )
    .await?;
    if !grants.contains("MEMORY_EDIT") && !grants.contains("MEMORY_ADMIN") {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Memory editing required",
        ));
    }
    let global = grants.contains("AGENT_MANAGE_ALL");
    if !agent::managed(&mut *db, agent, actor.user.id, global).await? {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "Agent not found"));
    }
    let (item, local_archives) = inspect_authorized(db, state, actor, agent, id).await?;
    let mail = grants.contains("MAIL_ACCESS") || grants.contains("MAIL_EDIT");
    Ok((item, CatalogueAccess { mail, local_archives }))
}

// Both read-only inspection and manual maintenance resolve the live grants
// and the agent first. The latter holds their locks through the operation.
pub(super) async fn inspect_authorized(
    db: &mut PgConnection,
    state: &AppState,
    actor: &Actor,
    agent: i32,
    id: Uuid,
) -> Result<(Item, Vec<i32>), ApiError> {
    // Independent notes need no archive credentials, graph traversal or remote
    // providers. Recheck source markers before taking this fast path.
    if memory::independent_note(db, id, agent).await? {
        let item = Item {
            node_kind: "memory".to_owned(),
            source_managed: false,
            revision: 0, // Independent notes have no file snapshot.
            document_format: None,
            descriptor: None,
            owned: true,
        };
        return Ok((item, Vec::new()));
    }
    let archives =
        messenger::archived_accounts(&mut *db, agent, state.encryption.as_deref(), &[]).await?;
    sqlx::query("SET LOCAL jit = off").execute(&mut *db).await?;
    static INSPECT: LazyLock<String> = LazyLock::new(|| {
        let evidence = super::evidence_source_sql();
        let sql = include_str!("action_item.sql")
            .replace(
                "/* references */",
                &document::agent_browse_graph_references_sql(evidence),
            )
            .replace("/* source */", evidence);
        messenger::with_archive_accounts(&sql, "$4::jsonb")
    });
    let item: Item = sqlx::query_as(&INSPECT)
        .bind(agent)
        .bind(id)
        .bind(actor.user.id)
        .bind(sqlx::types::Json(&archives))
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
    Ok((item, archives))
}

async fn files(
    db: &mut PgConnection,
    state: &AppState,
    agent: i32,
    id: Uuid,
    access: CatalogueAccess,
    verified: &[messenger::VerifiedArchive],
) -> Result<Vec<Entry>, ApiError> {
    let mut archives = access.local_archives;
    if !verified.is_empty() {
        archives.extend(
            messenger::verified_archives(db, agent, state.encryption.as_deref(), verified).await?,
        );
    }
    Ok(file_share::catalogue_locations(db, agent, id, access.mail, json!(archives)).await?)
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
    let mut tx = state.pool.begin_with(READ).await?;
    let (node, access) = inspect(&mut tx, &state, &actor, agent, id).await?;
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
            let actions = catalogue_in(tx, &state, &actor, agent, id, access)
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
    let mut tx = state.pool.begin_with(READ).await?;
    let (item, access) = inspect(&mut tx, state, actor, agent, id).await?;
    if item.node_kind != "file" {
        return Err(ApiError::new(StatusCode::CONFLICT, "File source changed"));
    }
    catalogue_in(tx, state, actor, agent, id, access).await
}

// Enter with an authorized snapshot. Drop the transaction before each remote
// operation, then repeat all source and grant checks in a fresh snapshot.
async fn catalogue_in(
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    state: &AppState,
    actor: &Actor,
    agent: i32,
    id: Uuid,
    mut access: CatalogueAccess,
) -> Result<Option<Entry>, ApiError> {
    let mut archives = Vec::new();
    if state.encryption.is_some() {
        let remote = messenger::remote_archives(&mut tx, agent).await?;
        let targets =
            file_share::catalogue_archives(&mut tx, agent, id, access.mail, &remote).await?;
        for (connection, service, protocol) in targets {
            tx.commit().await?;
            archives.extend(
                messenger::verify_archive(state, agent, connection, service, &protocol).await,
            );
            tx = state.pool.begin_with(READ).await?;
            let (fresh, allowed) = inspect(&mut tx, state, actor, agent, id).await?;
            if fresh.node_kind != "file" {
                return Err(ApiError::new(StatusCode::CONFLICT, "File source changed"));
            }
            access = allowed;
        }
    }
    let mail = access.mail;
    let candidates = files(&mut tx, state, agent, id, access, &archives)
        .await?
        .into_iter()
        .map(|e| e.entry)
        .collect::<Vec<_>>();
    tx.commit().await?;
    if candidates.is_empty() {
        return Ok(None);
    }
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
    let (fresh, access) = inspect(&mut tx, state, actor, agent, id).await?;
    if fresh.node_kind != "file" {
        return Err(ApiError::new(StatusCode::CONFLICT, "File source changed"));
    }
    let result = files(&mut tx, state, agent, id, access, &archives)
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
