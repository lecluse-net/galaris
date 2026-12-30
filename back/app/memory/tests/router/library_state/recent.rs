use super::super::dream_sources::{note, seed_external_analysis_evidence};
use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    agent: i32,
    peer: i32,
    owner: &str,
    global: &str,
    denied: &str,
    request: impl Fn(&str, &str) -> reqwest::RequestBuilder,
) -> TestResult<()> {
    assert_eq!(
        request(denied, "").send().await?.status(),
        StatusCode::FORBIDDEN
    );
    for query in ["?limit=0", "?limit=-1", "?limit=invalid"] {
        assert_eq!(
            request(owner, query).send().await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    let mut db = pool.begin().await?;
    let owned = seed_memory(&mut db, agent).await?;
    let other = seed_memory(&mut db, peer).await?;
    let document = seed_memory(&mut db, agent).await?;
    let expired = seed_memory(&mut db, agent).await?;
    let evidence = seed_external_analysis_evidence(&mut db, agent).await?;
    let message = evidence["source_evidence"][0]["message_id"]
        .as_str()
        .unwrap();
    let derived = note(&mut db, agent, evidence["source_evidence"].clone()).await?;
    let invalid = note(&mut db, agent, json!([{"message_id":"not-a-uuid"}])).await?;
    let mut additional = Vec::new();
    for _ in 0..50 {
        additional.push(seed_memory(&mut db, agent).await?);
    }
    sqlx::query(
        "UPDATE public.memory_items SET
           created_at = now() + CASE WHEN id = $1 THEN interval '2 hours' ELSE interval '1 hour' END,
           node_kind = CASE WHEN id=$2 THEN 'document' ELSE 'memory' END,
           valid_until = CASE WHEN id=$3 THEN now()-interval '1 minute' END
         WHERE id=ANY($4)",
    )
    .bind(other)
    .bind(document)
    .bind(expired)
    .bind([owned, other, derived, document, expired, invalid].as_slice())
    .execute(&mut *db)
    .await?;
    db.commit().await?;

    let page: Vec<Value> = request(owner, "")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(page.len(), 8);
    assert_eq!(page[0]["id"], json!(owned.max(derived)));
    assert_eq!(page[1]["id"], json!(owned.min(derived)));
    let expanded: Vec<Value> = request(owner, "?limit=51")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(expanded.len(), 51);
    assert_eq!(&expanded[..page.len()], page.as_slice());
    for row in &expanded {
        assert_eq!(row.as_object().unwrap().len(), 3);
        assert!(row["title"].is_string() && row["created_at"].is_string());
        assert!(
            ![other, document, expired, invalid]
                .iter()
                .any(|id| row["id"] == json!(id))
        );
    }
    let first: Vec<Value> = request(global, "?limit=1")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["id"], json!(other));
    sqlx::query("UPDATE public.messenger_messages SET deleted_at=now() WHERE id=$1")
        .bind(Uuid::parse_str(message)?)
        .execute(pool)
        .await?;
    let fresh: Vec<Value> = request(owner, "")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(fresh[0]["id"], json!(owned));
    assert!(fresh.iter().all(|row| row["id"] != json!(derived)));
    sqlx::query("DELETE FROM public.memory_items WHERE id=ANY($1)")
        .bind(&additional)
        .execute(pool)
        .await?;
    Ok(())
}
