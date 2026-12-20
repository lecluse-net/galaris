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
    let icons = PersonalIcons::for_user(&mut tx, &actor).list().await?;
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
    let (mut tx, _) = tree_write(&state, &actor, &headers).await?;
    let icon = PersonalIcons::for_user(&mut tx, &actor).add(name, data).await?;
    tx.commit().await?;
    Ok(Json(icon))
}

async fn resolve(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    body: Result<Json<Ids>, JsonRejection>,
) -> Result<Json<BTreeMap<Uuid, Option<String>>>, ApiError> {
    let (mut tx, reader) = read_scope(&state, &actor, &headers).await?;
    let Json(body) = body.map_err(|_| invalid(&headers))?;
    if body.document_ids.len() > 500 {
        return Err(invalid(&headers));
    }
    let values = PersonalIcons::for_user(&mut tx, &actor)
        .resolve(&body.document_ids, reader.global).await?;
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
    let (mut tx, global) = tree_write(&state, &actor, &headers).await?;
    let changed = PersonalIcons::for_user(&mut tx, &actor)
        .set(id, global, &icon, &headers).await?;
    super::Fact::DocumentIconChanged.commit_if(tx, changed).await?;
    Ok(Json(Icon { icon }))
}

// Icons can contain large data URLs. Keep them within the caller's
// transaction and only enumerate the library on explicit request.
struct PersonalIcons<'a> {
    db: &'a mut PgConnection,
    user: i32,
}

impl<'a> PersonalIcons<'a> {
    fn for_user(db: &'a mut PgConnection, actor: &Actor) -> Self {
        Self { db, user: actor.user.id }
    }

    async fn list(self) -> Result<Vec<LibraryIcon>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id,name,data FROM public.document_tag_icons
             WHERE user_id=$1 AND deleted_at IS NULL ORDER BY lower(name),id",
        )
        .bind(self.user)
        .fetch_all(self.db)
        .await
    }

    // The tree advisory lock serializes uploads by this user. Reusing the
    // stored name on a replay also avoids round-tripping the image bytes.
    async fn add(self, name: &str, data: String) -> Result<LibraryIcon, sqlx::Error> {
        let (id, name) = sqlx::query_as(
            "WITH existing AS MATERIALIZED (
                SELECT id,name FROM public.document_tag_icons
                WHERE user_id=$1 AND data=$3 AND deleted_at IS NULL ORDER BY id LIMIT 1
             ), added AS (
                INSERT INTO public.document_tag_icons(id,user_id,name,data,created_by)
                SELECT gen_random_uuid(),$1,$2,$3,$1 WHERE NOT EXISTS(SELECT FROM existing)
                RETURNING id,name
             ) SELECT * FROM existing UNION ALL SELECT * FROM added",
        )
        .bind(self.user).bind(name).bind(&data).fetch_one(self.db).await?;
        Ok(LibraryIcon { id, name, data })
    }

    async fn resolve(self, documents: &[Uuid], global: bool) -> Result<Vec<(Uuid, Option<String>)>, sqlx::Error> {
        if documents.is_empty() {
            return Ok(Vec::new());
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
        sqlx::query_as(&query)
            .bind(documents)
            .bind(self.user)
            .bind(None::<i32>)
            .bind(false)
            .bind(global)
            .bind(true)
            .fetch_all(self.db)
            .await
    }

    async fn set(self, id: Uuid, global: bool, icon: &Option<String>, headers: &HeaderMap) -> Result<bool, ApiError> {
        require_documents(self.db, self.user, global, &[id], headers).await?;
        let updated = sqlx::query(
            "INSERT INTO public.document_icons(id,user_id,document_id,icon)
             VALUES(gen_random_uuid(),$1,$2,$3)
             ON CONFLICT(user_id,document_id) DO UPDATE SET icon=excluded.icon
             WHERE document_icons.icon IS DISTINCT FROM excluded.icon",
        )
        .bind(self.user)
        .bind(id)
        .bind(icon)
        .execute(self.db)
        .await?;
        Ok(updated.rows_affected() > 0)
    }
}
