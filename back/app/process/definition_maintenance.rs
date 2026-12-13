//! Changes to saved history serialize with definition saves and sharing updates.

use axum::{
    Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::delete,
};

use super::{run_access::NATIVE_WRITE_ACL, sharing_router::definition_access};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    user::Actor,
};

const WRITE: &[&str] = &["PROCESS_EDIT", "PROCESS_ADMIN"];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/definitions/{code}/history/{revision}",
        delete(delete_revision),
    )
}

async fn delete_revision(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((code, revision)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, WRITE).await?;
    let revision = revision.trim().parse::<i64>().map_err(|_| {
        ApiError::path_validation("revision", "int_parsing", "Input should be a valid integer")
    })?;
    let mut tx = state.pool.begin().await?;
    let current: i32 = sqlx::query_scalar(
        "SELECT revision FROM public.process_definitions
         WHERE code=$1 AND bpmn_xml IS NOT NULL AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(&code)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Process not found"))?;

    // Check both the role and the definition after any wait for its owner.
    // The conflict itself discloses information about the current revision.
    actor.lock_grant(&mut tx, &headers, WRITE).await?;
    let definition = definition_access(&mut tx, &code, &actor, NATIVE_WRITE_ACL).await?;
    if revision >= i64::from(current) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The current Process revision cannot be deleted",
        ));
    }
    let removed = sqlx::query(
        "DELETE FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2::bigint",
    )
    .bind(definition.id)
    .bind(revision)
    .execute(&mut *tx)
    .await?;
    if removed.rows_affected() == 0 {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Process revision not found",
        ));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    history: &str,
    reader: &str,
    owner: &str,
    share: uuid::Uuid,
    reader_id: i32,
) {
    use serde_json::Value;

    let remove = |token: &str, revision: i32| {
        client
            .delete(format!("{history}/{revision}"))
            .bearer_auth(token)
            .send()
    };
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
         VALUES(gen_random_uuid(),$1,$2,false)",
    )
    .bind(share)
    .bind(reader_id)
    .execute(pool)
    .await
    .unwrap();
    for revision in [2, 3] {
        assert_eq!(
            remove(reader, revision).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    for revision in [3, 4] {
        assert_eq!(
            remove(owner, revision).await.unwrap().status(),
            StatusCode::CONFLICT
        );
    }
    sqlx::query("UPDATE public.share_grants SET can_write=true WHERE share_id=$1 AND user_id=$2")
        .bind(share)
        .bind(reader_id)
        .execute(pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(remove(reader, 2), remove(reader, 2));
    assert!(matches!(
        (a.unwrap().status(), b.unwrap().status()),
        (StatusCode::NO_CONTENT, StatusCode::NOT_FOUND)
            | (StatusCode::NOT_FOUND, StatusCode::NO_CONTENT)
    ));
    let page: Value = client
        .get(history)
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"][0]["revision"], 3);
    assert_eq!(page["items"][1]["revision"], 1);
    let current: Value = client
        .get(format!("{history}/3"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(current["detail"]["imports"]["a"], "after");
    assert_eq!(current["diff"]["current_revision"], 3);
}
