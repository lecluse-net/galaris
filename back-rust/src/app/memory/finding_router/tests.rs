use super::*;
use crate::app::memory::graph_roots::tests::fixture;
use serde_json::{Value, json};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_finding_dismissal_preserves_scope_and_resolution()
-> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let endpoint = format!("{}/findings", f.url.trim_end_matches("/graph"));
    let dismiss = |id: Uuid| {
        f.client
            .post(format!("{endpoint}/{id}/dismiss"))
            .bearer_auth(&f.token)
            .send()
    };
    let mut db = f.pool.begin().await?;
    let (own, other, foreign) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, agent) in [(own, f.agent), (other, f.agent), (foreign, f.peer)] {
        sqlx::query(
            "INSERT INTO public.memory_items
                (id,owner_agent_id,resource_id,revision,title,content_hash,search_text)
             VALUES($1,$2,$1::uuid::text,1,'Fixture',repeat('0',64),'Observation')",
        )
        .bind(id)
        .bind(agent)
        .execute(&mut *db)
        .await?;
    }
    let (pair, mixed, outside) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, primary, related) in [
        (pair, own, Some(other)),
        (mixed, own, Some(foreign)),
        (outside, foreign, None),
    ] {
        sqlx::query(
            "INSERT INTO public.memory_findings
                (id,kind,primary_item_id,primary_revision,related_item_id,related_revision,
                 proposed_action,score,threshold,fingerprint,details)
             VALUES($1,$2,$3,1,$4,$5,$6,0.98,0.9,$1::uuid::text,'{\"source\":\"fixture\"}')",
        )
        .bind(id)
        .bind(if related.is_some() {
            "duplicate"
        } else {
            "aging"
        })
        .bind(primary)
        .bind(related)
        .bind(related.map(|_| 1_i32))
        .bind(if related.is_some() {
            "merge_keep_oldest"
        } else {
            "mark_old"
        })
        .execute(&mut *db)
        .await?;
    }
    db.commit().await?;
    assert_eq!(dismiss(pair).await?.status(), StatusCode::FORBIDDEN);
    let grant = |code: &'static str| {
        sqlx::query(
            "INSERT INTO public.role_privileges(role_id,privilege_id)
             SELECT $1,id FROM public.privileges WHERE code=$2",
        )
        .bind(f.role)
        .bind(code)
        .execute(&f.pool)
    };
    grant("MEMORY_EDIT").await?;
    for id in [Uuid::new_v4(), mixed, outside] {
        assert_eq!(dismiss(id).await?.status(), StatusCode::NOT_FOUND);
    }
    let (first, second) = tokio::try_join!(dismiss(pair), dismiss(pair))?;
    let (success, conflict) = if first.status() == StatusCode::OK {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let response: Value = success.error_for_status()?.json().await?;
    assert_eq!(response["status"], "dismissed");
    assert_eq!(response["details"], json!({"source":"fixture"}));
    assert_eq!(response["related_item_id"], json!(other));
    assert!(response["resolved_at"].is_string());
    assert!(response.get("resolved_by").is_none());
    assert!(response.get("fingerprint").is_none());
    assert_eq!(dismiss(pair).await?.status(), StatusCode::CONFLICT);
    let listed: Value = f
        .client
        .get(format!(
            "{endpoint}?agent_id={}&finding_status=dismissed",
            f.agent
        ))
        .bearer_auth(&f.token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(listed, json!([response]));
    let resolver: i32 =
        sqlx::query_scalar("SELECT resolved_by FROM public.memory_findings WHERE id=$1")
            .bind(pair)
            .fetch_one(&f.pool)
            .await?;
    assert_eq!(resolver, f.user);

    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(f.role)
        .execute(&f.pool)
        .await?;
    grant("MEMORY_ADMIN").await?;
    assert_eq!(dismiss(outside).await?.status(), StatusCode::NOT_FOUND);
    grant("AGENT_MANAGE_ALL").await?;
    assert_eq!(dismiss(outside).await?.status(), StatusCode::OK);
    f.server.abort();
    Ok(())
}
