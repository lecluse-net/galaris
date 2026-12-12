//! Detailed recall for Memory extraction evaluations. Only ordinary Memory
//! items are eligible. Public search federation and LLM access writes are
//! intentionally absent from this path.
use super::browse::{self, RecallKind, RecallOptions};
use crate::core::{
    http::{ApiError, AppState},
    params,
    user::Actor,
};
use axum::http::HeaderMap;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) async fn lab_recall(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    agent: i32,
    contact: Option<Uuid>,
    topic_item: Option<Uuid>,
    query: &str,
) -> Result<Vec<Value>, ApiError> {
    const LIMIT: u16 = 10;
    const SETTING: &str = "MEMORY_RECALL_CANDIDATE_LIMIT";
    let input = browse::recall_input(json!({
        "agent_id":agent,
        "query":query.chars().take(4000).collect::<String>(),
        "limit":LIMIT,
        "memory_role":"ordinary",
        "contact_item_id":contact,
        "topic_item_id":topic_item,
    }))
    .ok_or_else(ApiError::internal)?;
    let stored = params::stored_value_in(&state.pool, SETTING).await?;
    let candidates = params::normalized_runtime_value(SETTING, stored.as_deref())
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(ApiError::internal)?
        .clamp(LIMIT, 500);
    let options = RecallOptions {
        semantic: None,
        candidates,
        kind: RecallKind::Lab,
    };
    browse::recall(state, None, actor, headers, input, options).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::memory::graph_roots::tests::fixture, core::params::crypto::Encryption};
    use axum::http::StatusCode;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_memory_lab_recall_rechecks_edit_and_agent_scope()
    -> Result<(), Box<dyn std::error::Error>> {
        let f = fixture().await?;
        f.server.abort();
        let state = AppState {
            pool: f.pool.clone(),
            secure_cookies: false,
            encryption: Some(Arc::new(
                Encryption::from_master_key(Some(&std::env::var("ENCRYPTION_MASTER_KEY")?), false)
                    .unwrap(),
            )),
            shutdown: CancellationToken::new(),
        };
        let headers = HeaderMap::new();
        let actor = Actor::authenticate(&state, &headers, &f.token)
            .await
            .unwrap();
        let id = Uuid::new_v4();
        let query = format!("memory://{id}");
        let recall = |agent| lab_recall(&state, &actor, &headers, agent, None, None, &query);
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,search_text,content_hash)
        VALUES($1,$2,$1::uuid::text,'Synthetic lab note','Synthetic observation',repeat('0',64))")
            .bind(id).bind(f.agent).execute(&f.pool).await?;

        // Library access alone cannot run an evaluation.
        assert_eq!(
            recall(f.agent).await.unwrap_err().status(),
            StatusCode::FORBIDDEN
        );
        sqlx::query("UPDATE public.role_privileges SET privilege_id=(SELECT id FROM public.privileges WHERE code='MEMORY_EXTRACTION_EVALUATION_EDIT') WHERE role_id=$1")
            .bind(f.role).execute(&f.pool).await?;
        assert_eq!(
            recall(f.peer).await.unwrap_err().status(),
            StatusCode::NOT_FOUND
        );
        let hits = recall(f.agent).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["item"]["id"], json!(id));
        assert!(hits[0]["score"].is_number());
        assert!(hits[0]["excerpt"].is_string());
        assert!(sqlx::query_scalar::<_,bool>("SELECT access_count=0 AND last_accessed_at IS NULL FROM public.memory_items WHERE id=$1")
            .bind(id).fetch_one(&f.pool).await?);

        sqlx::query("UPDATE public.memory_items SET metadata='{\"memory_role\":\"experience\"}' WHERE id=$1")
            .bind(id).execute(&f.pool).await?;
        assert!(recall(f.agent).await.unwrap().is_empty());
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
            .bind(f.role)
            .execute(&f.pool)
            .await?;
        assert_eq!(
            recall(f.agent).await.unwrap_err().status(),
            StatusCode::FORBIDDEN
        );
        Ok(())
    }
}
