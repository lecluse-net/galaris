//! Legacy /datasets HTTP bindings. Content and revisions belong to Document.

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{
        Path, Query, Request, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    app::document::data_lifecycle::{self as data, ContentEdit, Dataset, Library, Metadata},
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};

mod organization;
#[cfg(target_os = "linux")]
mod upload;
use data::sharing_changes::{self, Change};

pub(crate) fn coexist_routes() -> Router<AppState> {
    let files = get(attachments);
    #[cfg(target_os = "linux")]
    let files = files.post(upload::attach);
    organization::routes()
        .route("/api/datasets", get(list).post(create))
        .route("/api/datasets/{id}", get(read).patch(patch))
        .route("/api/datasets/{id}/usages", get(usages))
        .route("/api/datasets/{id}/attachments", files)
        .route(
            "/api/datasets/{id}/attachments/{attachment}",
            axum::routing::patch(rename_attachment),
        )
        .route("/api/datasets/{id}/sharing", get(sharing).put(set_grant))
        .route("/api/datasets/{id}/sharing-level", put(replace_sharing))
        .route("/api/datasets/{id}/owner", get(owner_options).patch(transfer))
        .route("/api/datasets/{id}/revisions", get(history))
        .route("/api/datasets/{id}/revisions/{number}", get(revision))
        .route("/api/datasets/{id}/content", put(save))
        .route(
            "/api/datasets/{id}/revisions/{number}/restore",
            post(restore),
        )
}

pub(crate) fn routes() -> Router<AppState> {
    coexist_routes().route("/api/datasets/{id}", axum::routing::delete(delete))
}

async fn usages(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    query: Result<Query<data::usage::Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filters) = query.map_err(|_| data::invalid("Invalid Dataset usage filter"))?;
    data::usage::list(&state, &actor, &headers, id, filters).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    title: String,
    #[serde(default = "initial_source")]
    content: String,
    owner_agent_id: Option<i32>,
}

fn initial_source() -> String {
    "[]".into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    content: String,
    expected_revision: i32,
    expected_lock_version: Option<i32>,
    title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    keywords: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    summary_content: Option<Option<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    expected_lock_version: i32,
    #[serde(default, deserialize_with = "present")]
    title: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    keywords: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    summary_content: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    read_only: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    global_access: Option<i32>,
    #[serde(default, deserialize_with = "present")]
    group_access: Option<i32>,
}

fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedRevision {
    expected_revision: i32,
}

#[derive(Deserialize)]
struct Deletion {
    expected_lock_version: i32,
}

#[derive(Deserialize)]
#[serde(default)]
struct Page {
    page: i64,
    page_size: i64,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 50,
        }
    }
}

async fn payload<T: DeserializeOwned>(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    request: Request,
    includes_source: bool,
) -> Result<T, ApiError> {
    authorize::require_any(&state.pool, actor, headers, data::EDIT).await?;
    let quota = if includes_source {
        data::request_limit(&state.pool).await?
    } else {
        512 * 1024
    };
    let raw = to_bytes(request.into_body(), quota)
        .await
        .map_err(|_| data::invalid("Dataset request exceeds its byte limit"))?;
    serde_json::from_slice(&raw).map_err(|_| data::invalid("Invalid Dataset request"))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Dataset>, ApiError> {
    let input: Create = payload(&state, &actor, &headers, request, true).await?;
    Ok(Json(
        data::create(
            &state,
            &actor,
            &headers,
            input.title,
            input.content,
            input.owner_agent_id,
        )
        .await?,
    ))
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Library>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| data::invalid("Invalid Dataset library filter"))?;
    Ok(Json(data::list(&state, &actor, &headers, query).await?))
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Dataset>, ApiError> {
    Ok(Json(data::read(&state, &actor, &headers, id).await?))
}

async fn attachments(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(data::attachments(&state, &actor, &headers, id).await?))
}

#[derive(Deserialize)]
struct Rename {
    name: String,
}

async fn rename_attachment(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, attachment)): Path<(Uuid, Uuid)>,
    body: Result<Json<Rename>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<()>, ApiError> {
    let Json(input) = body.map_err(|_| data::invalid("Invalid file name"))?;
    data::rename_attachment(&state, &actor, &headers, id, attachment, &input.name).await?;
    Ok(Json(()))
}

async fn sharing(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<crate::app::share::State>, ApiError> {
    Ok(Json(
        data::sharing_reads::sharing(&state, &actor, &headers, id).await?,
    ))
}

async fn set_grant(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let update = payload(&state, &actor, &headers, request, false).await?;
    sharing_changes::apply(&state, &actor, &headers, id, Change::Grant(update)).await?;
    Ok(Json(sharing_changes::grants(&state, &actor, &headers, id).await?))
}

async fn replace_sharing(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Json<crate::app::share::State>, ApiError> {
    let update = payload(&state, &actor, &headers, request, false).await?;
    sharing_changes::apply(&state, &actor, &headers, id, Change::Replace(update)).await?;
    Ok(Json(data::sharing_reads::sharing(&state, &actor, &headers, id).await?))
}

async fn transfer(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Json<Dataset>, ApiError> {
    let update = payload(&state, &actor, &headers, request, false).await?;
    sharing_changes::apply(&state, &actor, &headers, id, Change::Transfer(update)).await?;
    Ok(Json(data::read(&state, &actor, &headers, id).await?))
}

async fn owner_options(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<data::sharing_reads::OwnerOptions>, ApiError> {
    Ok(Json(
        data::sharing_reads::owner_options(&state, &actor, &headers, id).await?,
    ))
}

async fn save(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Json<Dataset>, ApiError> {
    let input: Save = payload(&state, &actor, &headers, request, true).await?;
    let edit = ContentEdit {
        source: input.content,
        expected_revision: input.expected_revision,
        expected_lock_version: input.expected_lock_version,
        metadata: Metadata {
            title: input.title,
            keywords: input.keywords,
            summary: input.summary_content,
            read_only: None,
        },
    };
    Ok(Json(data::save(&state, &actor, &headers, id, edit).await?))
}

async fn patch(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Json<Dataset>, ApiError> {
    let input: Update = payload(&state, &actor, &headers, request, false).await?;
    let metadata = Metadata {
        // Python metadata() applies str() to a supplied title, including null.
        title: input.title.map(|title| title.unwrap_or_else(|| "None".into())),
        keywords: input.keywords,
        summary: input.summary_content,
        read_only: input.read_only,
    };
    Ok(Json(
        data::patch(
            &state,
            &actor,
            &headers,
            id,
            input.expected_lock_version,
            metadata,
            (input.global_access, input.group_access),
        )
        .await?,
    ))
}

async fn delete(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(input): Query<Deletion>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    data::delete(&state, &actor, &headers, id, input.expected_lock_version).await?;
    Ok((StatusCode::OK, Json(Value::Null)))
}

async fn history(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<Uuid>, PathRejection>,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path(id) = path.map_err(|_| data::invalid("Invalid Dataset identity"))?;
    let Query(page) = query.map_err(|_| data::invalid("Invalid Dataset pagination"))?;
    Ok(Json(
        data::history(&state, &actor, &headers, id, page.page, page.page_size).await?,
    ))
}

async fn revision(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(Uuid, i32)>, PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path((id, number)) = path.map_err(|_| data::invalid("Invalid Dataset revision"))?;
    Ok(Json(
        data::revision(&state, &actor, &headers, id, number).await?,
    ))
}

async fn restore(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(Uuid, i32)>, PathRejection>,
    request: Request,
) -> Result<Json<Dataset>, ApiError> {
    let Path((id, number)) = path.map_err(|_| data::invalid("Invalid Dataset revision"))?;
    let input: ExpectedRevision = payload(&state, &actor, &headers, request, false).await?;
    Ok(Json(
        data::restore(
            &state,
            &actor,
            &headers,
            id,
            number,
            input.expected_revision,
        )
        .await?,
    ))
}

#[cfg(test)]
mod postgres;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_summary_null_is_distinguished_from_an_omitted_update() {
        let omitted: Update = serde_json::from_str(r#"{"expected_lock_version":1}"#).unwrap();
        let clear: Update =
            serde_json::from_str(r#"{"expected_lock_version":1,"summary_content":null}"#).unwrap();
        assert_eq!(omitted.summary_content, None);
        assert_eq!(clear.summary_content, Some(None));
    }
}
