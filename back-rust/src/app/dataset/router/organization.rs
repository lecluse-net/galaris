use axum::routing::{get, post, put};

use super::*;
use data::organization as org;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/datasets/tags", get(tags).post(create))
        .route("/api/datasets/tags/{id}", put(update).delete(remove))
        .route("/api/datasets/tags/{id}/sort", post(sort))
        .route("/api/datasets/library/facets", get(facets))
        .route("/api/datasets/library/move", post(move_placement))
        .route("/api/datasets/{id}/classification", put(classify))
}

async fn input<T: DeserializeOwned>(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    request: Request,
    max_bytes: usize,
) -> Result<T, ApiError> {
    authorize::require_any(&state.pool, actor, headers, data::READ).await?;
    let bytes = to_bytes(request.into_body(), max_bytes)
        .await
        .map_err(|_| data::invalid("Dataset classification request exceeds its byte limit"))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| data::invalid("Invalid Dataset classification request"))
}

async fn tags(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<org::Tag>>, ApiError> {
    Ok(Json(org::tags(&state, &actor, &headers).await?))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let body: org::TagCreate = input(&state, &actor, &headers, request, 16 * 1024).await?;
    Ok(Json(org::create(&state, &actor, &headers, body).await?))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Json<()>, ApiError> {
    let body: org::TagUpdate =
        input(&state, &actor, &headers, request, org::MAX_REQUEST_BYTES).await?;
    org::update(&state, &actor, &headers, id, body).await?;
    Ok(Json(()))
}

#[derive(Deserialize)]
struct Confirmation {
    confirmed: Option<String>,
}

#[derive(Deserialize)]
struct Descending {
    descending: Option<String>,
}

fn boolean(value: Option<&str>) -> Result<bool, ApiError> {
    match value.map(str::to_ascii_lowercase).as_deref() {
        None | Some("0" | "false" | "f" | "no" | "n" | "off") => Ok(false),
        Some("1" | "true" | "t" | "yes" | "y" | "on") => Ok(true),
        _ => Err(data::invalid("Invalid Dataset query parameter")),
    }
}

async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Confirmation>,
) -> Result<Json<Value>, ApiError> {
    let confirmed = boolean(query.confirmed.as_deref())?;
    Ok(Json(
        org::remove(&state, &actor, &headers, id, confirmed).await?,
    ))
}

async fn sort(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<Descending>,
) -> Result<Json<()>, ApiError> {
    let descending = boolean(query.descending.as_deref())?;
    org::sort(&state, &actor, &headers, id, descending).await?;
    Ok(Json(()))
}

async fn facets(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(org::facets(&state, &actor, &headers).await?))
}

async fn move_placement(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<()>, ApiError> {
    let body: org::PlacementMove = input(&state, &actor, &headers, request, 16 * 1024).await?;
    org::move_placement(&state, &actor, &headers, body).await?;
    Ok(Json(()))
}

async fn classify(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    request: Request,
) -> Result<Json<()>, ApiError> {
    let body: org::Classification =
        input(&state, &actor, &headers, request, org::MAX_REQUEST_BYTES).await?;
    org::classify(&state, &actor, &headers, id, body).await?;
    Ok(Json(()))
}
