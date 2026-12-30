use super::*;
use crate::app::document::agent_library::tests::{agent, document, user};
use serde_json::json;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_document_retired_goal_filing_preserves_manual_classification_and_active_leases()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let (owner, _) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
    let manager = agent(&mut tx, owner, "Synthetic", false).await;
    let (tracking, _) = document(&mut tx, None, Some(manager), "text", &[]).await;
    let goal: Uuid = sqlx::query_scalar(
        "INSERT INTO public.goals(id,agent_id,status,title,description,tracking_document_id)
         VALUES(gen_random_uuid(),$1,'PAUSED','Synthetic goal','Synthetic',$2) RETURNING id",
    )
    .bind(manager)
    .bind(tracking)
    .fetch_one(&mut *tx)
    .await?;
    let payload = json!({"user_id":owner,"goal_id":goal});
    let ids = (0..4).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    sqlx::query(
        "INSERT INTO public.document_automation_jobs
            (id,kind,idempotency_key,payload,status,available_at,locked_at,attempts,last_error)
         SELECT id,CASE WHEN n=4 THEN 'resource_cleanup' ELSE 'goal_folder_reconcile' END,
            id::text,$2,CASE WHEN n=2 THEN 'running' ELSE 'pending' END,
            now()+CASE WHEN n=3 THEN interval '1 day' ELSE interval '0 seconds' END,
            CASE WHEN n=2 THEN now() END,2,'Previous failure'
         FROM unnest($1::uuid[]) WITH ORDINALITY AS jobs(id,n)",
    )
    .bind(&ids)
    .bind(&payload)
    .execute(&mut *tx)
    .await?;
    assert!(drain_retired_filing(&mut tx).await?);
    assert!(!sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT FROM public.document_tags WHERE user_id=$1)
             OR EXISTS(SELECT FROM public.document_list_positions WHERE document_id=$2 AND at_root)")
        .bind(owner).bind(tracking).fetch_one(&mut *tx).await?);
    let folder: Uuid = sqlx::query_scalar(
        "WITH config AS (INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'document') RETURNING id)
         INSERT INTO public.document_tags(id,user_id,name,share_id,share_kind)
         SELECT gen_random_uuid(),$1,'Manual',id,'document' FROM config RETURNING id",
    )
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.document_tag_assignments(id,tag_id,document_id)
        VALUES(gen_random_uuid(),$1,$2)",
    )
    .bind(folder)
    .bind(tracking)
    .execute(&mut *tx)
    .await?;
    let active = sqlx::query(
        "UPDATE public.document_automation_jobs SET locked_at=now()-interval '11 minutes'
        WHERE id=$1 AND status='running' AND attempts=2",
    )
    .bind(ids[1])
    .execute(&mut *tx)
    .await?;
    assert_eq!(active.rows_affected(), 1);
    assert!(drain_retired_filing(&mut tx).await?);
    drain_retired_filing(&mut tx).await?;
    let jobs: Vec<(String, i32, bool, bool, Value)> = sqlx::query_as(
        "SELECT status,attempts,locked_at IS NULL,last_error IS NULL,payload
         FROM public.document_automation_jobs WHERE id=ANY($1) ORDER BY array_position($1,id)",
    )
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(
        jobs,
        vec![
            ("success".into(), 3, true, true, payload.clone()),
            ("success".into(), 3, true, true, payload.clone()),
            ("pending".into(), 2, true, false, payload.clone()),
            ("pending".into(), 2, true, false, payload)
        ]
    );
    let folders: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT t.id,t.name,a.document_id FROM public.document_tags t
         LEFT JOIN public.document_tag_assignments a ON t.id=a.tag_id WHERE t.user_id=$1",
    )
    .bind(owner)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(folders, vec![(folder, "Manual".into(), Some(tracking))]);
    tx.rollback().await?;
    Ok(())
}
