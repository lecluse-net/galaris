use axum::{
    Extension, Json, Router,
    extract::{OriginalUri, Path, Query, State, rejection::{JsonRejection, QueryRejection}},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{catalogue, content, edit, read};
use crate::app::document::list_topic_resources;
use crate::core::{
    authorize,
    http::{ApiError, AppState, localized},
    user::Actor,
};

const READ: &[&str] = &["TOPIC_ACCESS", "TOPIC_EDIT"];
const EDIT: &[&str] = &["TOPIC_EDIT"];
const MANAGE_ALL: &[&str] = &["AGENT_MANAGE_ALL"];
const DOCUMENT_READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
const DATA_READ: &[&str] = &["DATASET_READ", "DATASET_EDIT", "DATASET_ADMIN"];
const MEMORY_READ: &[&str] = &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"];
const WORK_READ: &[&str] = &["WORK_ACCESS", "WORK_EDIT"];
const TEXT_READ: &[&str] = &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"];
const VOICE_READ: &[&str] = &["VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL"];
const REFS: &[&str] = &[
    "WORK_ACCESS",
    "WORK_EDIT",
    "TOPIC_ACCESS",
    "TOPIC_EDIT",
    "CONVERSATION_ACCESS",
    "CONVERSATION_CONTROL",
    "VOICE_HISTORY_ACCESS",
    "VOICE_HISTORY_CONTROL",
    "CHAT_ACCESS",
    "DOCUMENT_ACCESS",
    "DOCUMENT_EDIT",
    "DOCUMENT_ADMIN",
    "MEMORY_ACCESS",
    "MEMORY_EDIT",
    "MEMORY_ADMIN",
    "DATASET_READ",
    "DATASET_EDIT",
    "DATASET_ADMIN",
];

pub(crate) fn routes(cleanup_available: bool) -> Router<AppState> {
    Router::new()
        .route("/api/topics", get(topic_page).post(create_topic))
        .route("/api/topics/refs", get(topic_refs))
        .route("/api/topics/keywords", get(topic_keywords))
        .route("/api/topics/conversation", get(conversation_topics))
        .route("/api/topics/document-library", get(document_library))
        .route("/api/topics/{id}/content", get(topic_content))
        .route("/api/topics/{id}/memories", get(topic_memories))
        .route("/api/topics/{id}/split", axum::routing::post(split_topic))
        .route("/api/topics/{id}/merge", axum::routing::post(merge_topic))
        .route("/api/topics/{id}", get(topic_detail).put(update_topic).delete(delete_topic))
        .route(
            "/api/topics/resources/{kind}/{id}",
            axum::routing::put(assignment::change_resource),
        )
        .route(
            "/api/topics/documents/classification-batch",
            axum::routing::post(assignment::move_documents),
        )
        .route(
            "/api/topics/documents/{id}/classification",
            axum::routing::put(assignment::move_document),
        )
        .layer(Extension(StorageCleanup(cleanup_available)))
}

#[derive(Clone, Copy)]
struct StorageCleanup(bool);

fn invalid_query(_: QueryRejection) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Topic query.")
}

fn input<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(input)| input).map_err(|error| match error {
        JsonRejection::JsonSyntaxError(_) => ApiError::invalid_body("json_invalid", "JSON decode error"),
        JsonRejection::MissingJsonContentType(_) => ApiError::invalid_body(
            "model_attributes_type",
            "Input should be a valid dictionary or object to extract fields from",
        ),
        JsonRejection::JsonDataError(_) => ApiError::invalid_body("value_error", "Invalid Topic data"),
        other => ApiError::new(other.status(), "Unable to read Topic request."),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicMerge {
    target_topic_id: Uuid,
}

async fn merge_topic(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Extension(StorageCleanup(cleanup)): Extension<StorageCleanup>,
    body: Result<Json<TopicMerge>, JsonRejection>,
) -> Result<Json<edit::MutationResult>, ApiError> {
    let data = input(body)?;
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    require_global(&mut db, &actor, &headers).await?;
    let result = edit::merge(&mut db, id, data.target_topic_id, actor.user.id, cleanup)
        .await
        .map_err(|error| edit_error(&headers, error))?;
    db.commit().await?;
    Ok(Json(result))
}

async fn delete_topic(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Extension(StorageCleanup(cleanup)): Extension<StorageCleanup>,
) -> Result<StatusCode, ApiError> {
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    require_global(&mut db, &actor, &headers).await?;
    edit::delete(&mut db, id, actor.user.id, cleanup)
        .await
        .map_err(|error| edit_error(&headers, error))?;
    crate::core::events::Fact::TopicDeleted.commit(db).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicSplit {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    keywords: Vec<String>,
    memory_item_ids: Vec<Uuid>,
}

async fn split_topic(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<TopicSplit>, JsonRejection>,
) -> Result<(StatusCode, Json<edit::MutationResult>), ApiError> {
    let split = input(body)?;
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    require_global(&mut db, &actor, &headers).await?;
    let draft = edit::Draft {
        title: split.title,
        description: split.description,
        keywords: split.keywords,
    };
    let result = edit::split(
        &mut db,
        id,
        draft,
        split.memory_item_ids,
        actor.user.id,
        actor.user.language.as_deref(),
    )
    .await
    .map_err(|error| edit_error(&headers, error))?;
    db.commit().await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn granted(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    codes: &[&str],
) -> Result<bool, sqlx::Error> {
    authorize::lock_any(db, actor.user.id, actor.role_id, codes).await
}

fn memory_error(error: content::MemoriesError) -> ApiError {
    match error {
        content::MemoriesError::MissingProjection => {
            ApiError::new(StatusCode::NOT_FOUND, "Topic projection not found.")
        }
        content::MemoriesError::Storage(error) => error.into(),
    }
}

#[derive(Deserialize)]
struct TopicContentQuery {
    #[serde(default = "default_limit")]
    limit: i64,
}

async fn topic_content(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    query: Result<Query<TopicContentQuery>, QueryRejection>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let Query(query) = query.map_err(invalid_query)?;
    if !(1..=500).contains(&query.limit) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Topic content limit.",
        ));
    }
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    let topic = read::detail(&mut db, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    let global = global_scope(&mut db, &actor).await?;
    let scope = catalogue::Scope {
        user: actor.user.id,
        global,
    };
    let sections = content::Sections {
        work: granted(&mut db, &actor, WORK_READ).await?,
        text: granted(&mut db, &actor, TEXT_READ).await?,
        voice: granted(&mut db, &actor, VOICE_READ).await?,
        memories: granted(&mut db, &actor, MEMORY_READ).await?,
        documents: granted(&mut db, &actor, DOCUMENT_READ).await?,
        datasets: granted(&mut db, &actor, DATA_READ).await?,
    };
    let resources = if sections.documents || sections.datasets {
        let process_admin = granted(&mut db, &actor, &["PROCESS_ADMIN"]).await?;
        list_topic_resources(
            &mut db,
            Some(&[id]),
            actor.user.id,
            global,
            process_admin,
            true,
        )
        .await?
        .into_iter()
        .filter(|value| (sections.documents && !value.data) || (sections.datasets && value.data))
        .collect()
    } else {
        Vec::new()
    };
    let result = content::dossier(&mut db, topic, scope, sections, resources, query.limit)
        .await
        .map_err(memory_error)?;
    db.commit().await?;
    Ok(Json(result))
}

async fn topic_memories(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<content::LinkedMemory>>, ApiError> {
    // At READ COMMITTED a concurrent first opening sees the projection
    // created by the previous lock holder instead of failing serialization.
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    if !granted(&mut db, &actor, MEMORY_READ).await? {
        db.commit().await?;
        return Ok(Json(Vec::new()));
    }
    let mut topic = read::detail(&mut db, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    edit::materialize_projection(&mut db, &mut topic, actor.user.id)
        .await
        .map_err(|error| edit_error(&headers, error))?;
    let global = global_scope(&mut db, &actor).await?;
    let mut documents = Vec::new();
    if granted(&mut db, &actor, DOCUMENT_READ).await? {
        let process_admin = granted(&mut db, &actor, &["PROCESS_ADMIN"]).await?;
        documents = list_topic_resources(
            &mut db,
            Some(&[id]),
            actor.user.id,
            global,
            process_admin,
            true,
        )
        .await?
        .into_iter()
        .filter(|value| !value.data)
        .map(|value| value.id)
        .collect();
    }
    let result = content::memories(
        &mut db,
        &topic,
        catalogue::Scope {
            user: actor.user.id,
            global,
        },
        &documents,
    )
    .await
    .map_err(memory_error)?;
    db.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct TopicQuery {
    #[serde(default)]
    skip: i64,
    #[serde(default = "default_limit")]
    limit: i64,
    q: Option<String>,
    month: Option<String>,
}

fn default_limit() -> i64 {
    50
}

async fn topic_page(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<TopicQuery>, QueryRejection>,
) -> Result<Json<catalogue::Page>, ApiError> {
    let Query(query) = query.map_err(invalid_query)?;
    let invalid = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Topic catalogue filters.",
        )
    };
    if query.skip < 0
        || !(1..=500).contains(&query.limit)
        || query
            .q
            .as_ref()
            .is_some_and(|q| q.chars().count() > 500 || q.contains('\0'))
    {
        return Err(invalid());
    }
    let timezone = std::env::var("TZ")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(chrono_tz::UTC);
    let month = catalogue::Month::select(query.month.as_deref(), chrono::Utc::now(), timezone)
        .ok_or_else(invalid)?;
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    let global = global_scope(&mut db, &actor).await?;
    let process_admin =
        authorize::lock_any(&mut db, actor.user.id, actor.role_id, &["PROCESS_ADMIN"]).await?;
    let mut page = catalogue::page(
        &mut db,
        catalogue::Scope {
            user: actor.user.id,
            global,
        },
        None,
        month,
        query.q.as_deref(),
        query.skip,
        query.limit,
    )
    .await?;
    let resources = list_topic_resources(
        &mut db,
        Some(&page.topic_ids()),
        actor.user.id,
        global,
        process_admin,
        true,
    )
    .await?;
    page.attach_documents(resources);
    db.commit().await?;
    Ok(Json(page))
}

#[derive(serde::Serialize)]
struct TopicBranch {
    #[serde(flatten)]
    topic: read::TopicRef,
    keywords: Vec<String>,
    document_count: usize,
    without_keywords_count: usize,
}

async fn document_library(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<TopicBranch>>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, DOCUMENT_READ, true).await?;
    let global = global_scope(&mut db, &actor).await?;
    let resources =
        list_topic_resources(&mut db, None, actor.user.id, global, false, false).await?;
    #[derive(Default)]
    struct Group {
        count: usize,
        none: usize,
        keywords: std::collections::BTreeSet<String>,
    }
    let mut groups = std::collections::HashMap::<Uuid, Group>::new();
    for resource in resources {
        let group = groups.entry(resource.topic_id).or_default();
        group.count += 1;
        group.none += usize::from(resource.keywords.0.is_empty());
        group.keywords.extend(resource.keywords.0);
    }
    let ids = groups.keys().copied().collect::<Vec<_>>();
    let refs = read::refs(&mut db, &ids).await?;
    let branches = refs
        .into_iter()
        .filter_map(|topic| {
            let group = groups.remove(&topic.id)?;
            let mut keywords: Vec<_> = group.keywords.into_iter().collect();
            keywords.sort_by_cached_key(|value| read::casefold(value));
            Some(TopicBranch {
                topic,
                keywords,
                document_count: group.count,
                without_keywords_count: group.none,
            })
        })
        .collect();
    db.commit().await?;
    Ok(Json(branches))
}

async fn require_global(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if global_scope(db, actor).await? {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "Global Agent management is required",
                "La gestion globale des agents est requise",
                "需要全局智能体管理权限",
            ],
        ),
    ))
}

async fn global_scope(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
) -> Result<bool, sqlx::Error> {
    authorize::lock_any(db, actor.user.id, actor.role_id, MANAGE_ALL).await
}

async fn create_topic(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<edit::Draft>, JsonRejection>,
) -> Result<(StatusCode, Json<read::Topic>), ApiError> {
    let draft = input(body)?;
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    require_global(&mut db, &actor, &headers).await?;
    let topic = edit::create(
        &mut db,
        draft,
        actor.user.id,
        actor.user.language.as_deref(),
    )
    .await
    .map_err(|error| edit_error(&headers, error))?;
    crate::core::events::Fact::TopicCreated.commit(db).await?;
    Ok((StatusCode::CREATED, Json(topic)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicUpdate {
    revision: i32,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    keywords: Vec<String>,
}

async fn update_topic(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<TopicUpdate>, JsonRejection>,
) -> Result<Json<read::Topic>, ApiError> {
    let update = input(body)?;
    let mut db = transaction(&state, &actor, &headers, EDIT, false).await?;
    require_global(&mut db, &actor, &headers).await?;
    let draft = edit::Draft {
        title: update.title,
        description: update.description,
        keywords: update.keywords,
    };
    let topic = edit::update(&mut db, id, update.revision, draft, actor.user.id)
        .await
        .map_err(|error| edit_error(&headers, error))?;
    crate::core::events::Fact::TopicUpdated
        .commit_if(db, topic.revision != update.revision)
        .await?;
    Ok(Json(topic))
}

fn edit_error(headers: &HeaderMap, error: edit::EditError) -> ApiError {
    match error {
        edit::EditError::InvalidDraft => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "Invalid Topic fields.",
                    "Champs du sujet invalides.",
                    "主题字段无效。",
                ],
            ),
        ),
        edit::EditError::Missing => not_found(headers),
        edit::EditError::Conflict => ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "The Topic was modified by another operation.",
                    "Le sujet a été modifié par une autre opération.",
                    "主题已由另一项操作修改。",
                ],
            ),
        ),
        edit::EditError::Storage(error) => error.into(),
    }
}

async fn transaction(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    privileges: &[&str],
    consistent_read: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    authorize::require_any(&state.pool, actor, headers, privileges).await?;
    let mut db = state.pool.begin().await?;
    if consistent_read {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *db)
            .await?;
    }
    if !authorize::lock_any(&mut db, actor.user.id, actor.role_id, privileges).await? {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Topic access denied"));
    }
    Ok(db)
}

async fn topic_detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<read::Topic>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ, false).await?;
    let topic = read::detail(&mut db, id)
        .await?
        .ok_or_else(|| not_found(&headers))?;
    db.commit().await?;
    Ok(Json(topic))
}

async fn topic_keywords(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<String>>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, READ, false).await?;
    let result = read::keywords(&mut db).await?;
    db.commit().await?;
    Ok(Json(result))
}

fn reference_ids(query: &str) -> Option<Vec<Uuid>> {
    let mut ids = Vec::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if name != "ids" {
            continue;
        }
        if ids.len() == 500 {
            return None;
        }
        ids.push(value.parse().ok()?);
    }
    Some(ids)
}

async fn topic_refs(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Json<Vec<read::TopicRef>>, ApiError> {
    let mut db = transaction(&state, &actor, &headers, REFS, false).await?;
    let ids = reference_ids(uri.query().unwrap_or_default()).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Supply at most 500 valid Topic identifiers.",
        )
    })?;
    let result = if ids.is_empty() {
        Vec::new()
    } else {
        read::refs(&mut db, &ids).await?
    };
    db.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct ConversationQuery {
    connection_id: i32,
    room_id: String,
}

async fn conversation_topics(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<ConversationQuery>, QueryRejection>,
) -> Result<Json<Vec<read::Topic>>, ApiError> {
    let Query(query) = query.map_err(invalid_query)?;
    let mut db = transaction(&state, &actor, &headers, READ, true).await?;
    if query.connection_id <= 0
        || query.room_id.is_empty()
        || query.room_id.chars().count() > 512
        || query.room_id.contains('\0')
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Topic conversation coordinates.",
        ));
    }
    let global = global_scope(&mut db, &actor).await?;
    let result = read::conversation(
        &mut db,
        query.connection_id,
        &query.room_id,
        actor.user.id,
        global,
    )
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Conversation not found"))?;
    db.commit().await?;
    Ok(Json(result))
}

fn not_found(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            ["Topic not found", "Sujet introuvable", "未找到主题"],
        ),
    )
}

mod assignment;
#[cfg(test)]
mod tests;
