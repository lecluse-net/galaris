//! Usage discovery authorizes the Data document and each referring domain
//! independently. Counts and pages observe the same live policy snapshot.
use super::*;
use crate::app::{document, process};
use serde_json::json;

#[derive(Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Documents,
    Processes,
    Agents,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Filters {
    kind: Kind,
    page: Option<i64>,
    page_size: Option<i64>,
}

const CANDIDATES: &str =
    "SELECT d.id,d.title,d.document_format,d.owner_user_id,d.owner_agent_id,d.share_id,
            d.read_only,s.global_access,s.group_access,false AS orphan_process
     FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
     WHERE d.deleted_at IS NULL AND s.deleted_at IS NULL AND s.resource_kind='document'";

pub(super) async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let invalid = || data::invalid("Invalid Dataset usage filter");
    let Query(filters) = query.map_err(|_| invalid())?;
    let size = filters.page_size.unwrap_or(50);
    let page = filters.page.unwrap_or(1);
    if page < 1 || !(1..=500).contains(&size) {
        return Err(invalid());
    }
    let offset = (page - 1).checked_mul(size).ok_or_else(invalid)?;
    authorize::require_any(&state.pool, &actor, &headers, data::READ).await?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let user = actor.user.id;
    if !authorize::lock_any(&mut tx, user, actor.role_id, data::READ).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Dataset access denied",
        ));
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let acl = document::candidate_read_sql();
    let uris: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT ARRAY['data://' || candidate.id] || ARRAY(
             SELECT 'document://' || a.legacy_document_id
             FROM public.dataset_aliases a WHERE a.dataset_id=candidate.id)
         FROM ({CANDIDATES} AND d.id=$1 AND d.document_format='data' AND d.content IS NOT NULL) candidate
         JOIN LATERAL ({acl}) acl ON acl.allowed"
    ))
    .bind(id).bind(user).bind(None::<i32>).bind(false).bind(global).bind(true)
    .fetch_optional(&mut *tx).await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Dataset not found or unavailable"))?;

    let privileges: &[&str] = match filters.kind {
        Kind::Documents => &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"],
        Kind::Processes => &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"],
        Kind::Agents => &["AGENT_ACCESS"],
    };
    let (total, items): (i64, Value) = if !authorize::check_any_in(&mut *tx, &actor, privileges)
        .await?
    {
        (0, json!([]))
    } else {
        match filters.kind {
            Kind::Documents => {
                let sql = include_str!("usage/documents.sql")
                    .replace("/* candidates */", CANDIDATES)
                    .replace("/* access */", &acl);
                sqlx::query_as(&sql)
                    .bind(&uris)
                    .bind(user)
                    .bind(None::<i32>)
                    .bind(false)
                    .bind(global)
                    .bind(true)
                    .bind(size)
                    .bind(offset)
                    .fetch_one(&mut *tx)
                    .await?
            }
            Kind::Processes => {
                let admin = authorize::check_any_in(&mut *tx, &actor, &["PROCESS_ADMIN"]).await?;
                let runs =
                    admin || authorize::check_any_in(&mut *tx, &actor, &["PROCESS_READ"]).await?;
                let sql = include_str!("usage/processes.sql")
                    .replace("/* visible definitions */", &process::definition_read_sql());
                sqlx::query_as(&sql)
                    .bind(&uris)
                    .bind(user)
                    .bind(global)
                    .bind(None::<i32>)
                    .bind(admin)
                    .bind(runs)
                    .bind(size)
                    .bind(offset)
                    .fetch_one(&mut *tx)
                    .await?
            }
            Kind::Agents => {
                sqlx::query_as(include_str!("usage/agents.sql"))
                    .bind(&uris)
                    .bind(user)
                    .bind(global)
                    .bind(size)
                    .bind(offset)
                    .fetch_one(&mut *tx)
                    .await?
            }
        }
    };
    tx.commit().await?;
    Ok(Json(
        json!({"items":items,"total":total,"kind":filters.kind}),
    ))
}
