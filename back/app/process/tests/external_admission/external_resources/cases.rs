#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_external_resource_metadata_rechecks_agent_access()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test"
    );
    let run = Uuid::new_v4();
    let work = Uuid::new_v4();
    let id = Uuid::new_v4();
    let agent:i32 = sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id
        ), title AS (INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id)
        INSERT INTO agents(code,user_id,title_id,first_name,last_name)
        SELECT $2,owner.id,title.id,'Synthetic','Process' FROM owner,title RETURNING id"
    ).bind(format!("files-{run}@example.invalid")).bind(format!("files-{run}")).fetch_one(&mut *tx).await?;
    sqlx::query(
        "WITH source AS (
        INSERT INTO files(id,name,original_name,media_type,size_bytes,sha256,backend,storage_key)
        VALUES($1,'report.txt','report.txt','text/plain',13,repeat('a',64),'disk',$2) RETURNING id)
        INSERT INTO file_owners(id,file_id,agent_id) SELECT gen_random_uuid(),id,$3 FROM source",
    )
    .bind(id)
    .bind(storage::file_key(id))
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO params(name,value) VALUES($1,'600'),($2,'https://callback.example.invalid/')
        ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(TTL)
    .bind(BASE_URL)
    .execute(&mut *tx)
    .await?;
    let uri = format!("file://{id}");
    let mut req: Request = serde_json::from_value(json!({
        "workflow_id":"external","agent_id":agent,"work_id":work,"runtime":"internal",
        "files":[{"uri":format!(" {} ",uri.to_uppercase()), "slot":"input","description":"Draft"},{"uri":uri}]
    }))?;
    let before = Utc::now();
    let refs = files(&mut tx, &req, run).await.unwrap();
    assert_eq!(refs.len(), 2);
    assert_ne!(refs[0]["id"], refs[1]["id"]);
    assert_eq!(refs[0]["slot"], "input");
    assert_eq!(refs[0]["description"], "Draft");
    assert!(refs[1]["slot"].is_null());
    for item in &refs {
        let key = item["id"].as_str().unwrap();
        assert_eq!(key.len(), 32);
        assert_eq!(item["uri"], uri);
        assert_eq!(item["work_id"], json!(work));
        assert_eq!(item["filename"], "report.txt");
        assert_eq!(item["content_type"], "text/plain");
        assert_eq!(item["size"], 13);
        assert_eq!(
            item["download_url"],
            format!("https://callback.example.invalid/api/processes/runs/{run}/files/{key}")
        );
        let expiry: chrono::DateTime<Utc> = serde_json::from_value(item["expires_at"].clone())?;
        assert!(
            expiry >= before + TimeDelta::seconds(600)
                && expiry <= Utc::now() + TimeDelta::seconds(600)
        );
    }
    let owner = req.agent_id;
    req.agent_id = -1;
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    req.agent_id = owner;
    sqlx::query("UPDATE files SET size_bytes=$2 WHERE id=$1")
        .bind(id)
        .bind(536_870_913_i64)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap()[0]["size"],
        536_870_913
    );
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    req.files.truncate(1);
    req.files[0].uri = "file:///synthetic/unmanaged.txt".to_owned();
    assert_eq!(
        files(&mut tx, &req, run).await.unwrap_err().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Browser providers authorize at dispatch and download. Admission
    // issues a slot, without claiming that the source is readable.
    for resource in ["console://folder/", "https://example.invalid/file"] {
        req.files[0].uri = resource.to_owned();
        let pending = files(&mut tx, &req, run).await.unwrap();
        assert_eq!(pending[0]["provider_resource"], true);
        assert!(pending[0]["size"].is_null());
        assert_eq!(pending[0]["uri"], resource);
    }
    tx.rollback().await?;
    Ok(())
}
