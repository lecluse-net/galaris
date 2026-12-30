#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_work_exports_keep_order_and_recheck_grants_and_digest()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::document::agent_library::tests::{agent, user};
    let pool = sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()").fetch_one(&pool).await?,
        "rust_test",
    );
    let mut tx = pool.begin().await?;
    let (reader, _) = user(&mut tx, &["DOCUMENT_ACCESS"]).await;
    let (unlicensed, _) = user(&mut tx, &["FILE_ACCESS"]).await;
    let producer = agent(&mut tx, reader, "Synthetic export producer", false).await;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,objective,status,paused,data)
         VALUES($1,'Export',$2,$3,false,0,'Read','ERROR',false,'{}')",
    )
    .bind(work).bind(producer).bind(reader).execute(&mut *tx).await?;
    let mut uris = Vec::new();
    for (name, body) in [("First", "[1]"), ("Second.JSON", "[2]")] {
        let (receipt, _) = create(
            &mut tx, producer, work, Uuid::new_v4(),
            json!({"path":"data://","name":name,"content":body}),
        ).await.unwrap();
        uris.push(receipt["uri"].as_str().unwrap().to_owned());
    }
    let request = [uris[1].clone(), uris[0].clone(), uris[1].clone()];
    let result = export_data_batch(&mut tx, producer, reader, work, &request).await.unwrap();
    assert_eq!(result, [
        ("Second.JSON".to_owned(), b"[2]".to_vec()),
        ("First.json".to_owned(), b"[1]".to_vec()),
        ("Second.JSON".to_owned(), b"[2]".to_vec()),
    ]);
    assert!(matches!(
        export_data_batch(&mut tx, producer, reader, Uuid::new_v4(), &request).await,
        Err(InferenceError::Forbidden)
    ));
    assert!(matches!(
        export_data_batch(&mut tx, producer, unlicensed, work, &request).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("UPDATE public.documents SET content_hash=repeat('0',64) WHERE id=$1")
        .bind(Uuid::parse_str(uris[0].strip_prefix("data://").unwrap())?)
        .execute(&mut *tx).await?;
    assert!(matches!(
        export_data_batch(&mut tx, producer, reader, work, &request).await,
        Err(InferenceError::InvalidRequest(_))
    ));
    tx.rollback().await?;
    Ok(())
}
