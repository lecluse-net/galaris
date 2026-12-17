use std::collections::BTreeMap;

use crate::app::document::{
    agent_library::read_scope,
    data_lifecycle::organization::{MAX_REQUEST_BYTES, validate_personal_icon},
    live_acl,
};
use axum::{extract::DefaultBodyLimit, routing::post};

use super::*;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/tag-icons", get(list).post(upload))
        .route("/api/documents/icons/resolve", post(resolve))
        .route("/api/documents/{document_id}/icon", put(save))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}

#[derive(Serialize, sqlx::FromRow)]
struct LibraryIcon {
    id: Uuid,
    name: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    name: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ids {
    document_ids: Vec<Uuid>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Icon {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    icon: Option<String>,
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid document icon.",
                "Icône de document invalide.",
                "文档图标无效。",
            ],
        ),
    )
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
) -> Result<Json<Vec<LibraryIcon>>, ApiError> {
    let (mut tx, _) = read_scope(&state, &actor, &headers).await?;
    let icons = sqlx::query_as(
        "SELECT id,name,data FROM public.document_tag_icons
         WHERE user_id=$1 AND deleted_at IS NULL ORDER BY lower(name),id",
    )
    .bind(actor.user.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(icons))
}

async fn upload(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Upload>, JsonRejection>,
) -> Result<Json<LibraryIcon>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Json(input) = body.map_err(|_| invalid(&headers))?;
    let name = input.name.trim();
    let data = input.data.trim();
    if !(1..=100).contains(&name.chars().count())
        || name.contains('\0')
        || !data.starts_with("data:image/")
    {
        return Err(invalid(&headers));
    }
    let data = validate_personal_icon(Some(data.to_owned()))
        .await?
        .ok_or_else(|| invalid(&headers))?;
    let user = actor.user.id;
    let mut tx = tree_write(&state, &actor, &headers).await?;
    let existing = sqlx::query_as(
        "SELECT id,name,data FROM public.document_tag_icons
         WHERE user_id=$1 AND data=$2 AND deleted_at IS NULL ORDER BY id LIMIT 1",
    )
    .bind(user)
    .bind(&data)
    .fetch_optional(&mut *tx)
    .await?;
    let icon = if let Some(icon) = existing {
        icon
    } else {
        sqlx::query_as(
            "INSERT INTO public.document_tag_icons(id,user_id,name,data,created_by)
             VALUES(gen_random_uuid(),$1,$2,$3,$1) RETURNING id,name,data",
        )
        .bind(user)
        .bind(name)
        .bind(&data)
        .fetch_one(&mut *tx)
        .await?
    };
    tx.commit().await?;
    Ok(Json(icon))
}

async fn resolve(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Ids>, JsonRejection>,
) -> Result<Json<BTreeMap<Uuid, Option<String>>>, ApiError> {
    let (mut tx, global) = read_scope(&state, &actor, &headers).await?;
    let Json(body) = body.map_err(|_| invalid(&headers))?;
    if body.document_ids.len() > 500 {
        return Err(invalid(&headers));
    }
    let query = format!(
        "WITH candidates AS (
           SELECT d.id,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,
                  d.read_only,s.global_access,s.group_access,false AS orphan_process
           FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
           WHERE d.id=ANY($1) AND d.deleted_at IS NULL AND s.deleted_at IS NULL
             AND s.resource_kind='document' AND d.document_format NOT IN ('dataset','process')
         )
         SELECT candidate.id, i.icon FROM candidates candidate
         JOIN LATERAL ({}) acl ON acl.allowed
         LEFT JOIN public.document_icons i ON i.document_id=candidate.id AND i.user_id=$2",
        live_acl::candidate_subquery()
    );
    let values: Vec<(Uuid, Option<String>)> = sqlx::query_as(&query)
        .bind(body.document_ids)
        .bind(actor.user.id)
        .bind(None::<i32>)
        .bind(false)
        .bind(global)
        .bind(true)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(
        values
            .into_iter()
            .map(|(id, value)| (id, value.filter(|value| !folder_icon(value))))
            .collect(),
    ))
}

fn folder_icon(value: &str) -> bool {
    value.starts_with("folder:") || value.starts_with("folder-open:")
}

async fn save(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: Result<Json<Icon>, JsonRejection>,
) -> Result<Json<Icon>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, ACCESS).await?;
    let Json(body) = body.map_err(|_| invalid(&headers))?;
    if body.icon.as_deref().is_some_and(folder_icon) {
        return Err(invalid(&headers));
    }
    let icon = validate_personal_icon(body.icon).await?;
    let mut tx = tree_write(&state, &actor, &headers).await?;
    require_document(&mut tx, &actor, &headers, id).await?;
    let updated = sqlx::query(
        "INSERT INTO public.document_icons(id,user_id,document_id,icon)
         VALUES(gen_random_uuid(),$1,$2,$3)
         ON CONFLICT(user_id,document_id) DO UPDATE SET icon=excluded.icon
         WHERE document_icons.icon IS DISTINCT FROM excluded.icon",
    )
    .bind(actor.user.id)
    .bind(id)
    .bind(&icon)
    .execute(&mut *tx)
    .await?;
    super::Fact::DocumentIconChanged.commit_if(tx, updated.rows_affected() > 0).await?;
    Ok(Json(Icon { icon }))
}
