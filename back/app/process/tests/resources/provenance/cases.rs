#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_directory_provenance_revalidates_inputs_and_sources()
-> Result<(), sqlx::Error> {
    crate::subscribe_process_events();
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let (owner, viewer, run, _) = runs::fixture(&mut tx).await?;
    sqlx::query(
        "INSERT INTO public.connections(service_id,agent_id,singleton_key,active)
        SELECT id,$1,0,true FROM public.services WHERE code='file_sharing' ON CONFLICT DO NOTHING",
    )
    .bind(owner)
    .execute(&mut *tx)
    .await?;
    let source = Uuid::new_v4();
    let file = Uuid::new_v4();
    let checksum = "ab".repeat(32);
    for id in [file, source] {
        sqlx::query(
            "WITH entry AS (
                INSERT INTO public.files(id,backend,storage_key,name,media_type,size_bytes,sha256)
                VALUES($1,'disk',$2,'synthetic.png','image/png',17,$3) RETURNING id
              ) INSERT INTO public.file_owners(id,file_id,agent_id)
                SELECT gen_random_uuid(),id,$4 FROM entry",
        )
        .bind(id)
        .bind(crate::core::storage::file_key(id))
        .bind(&checksum)
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    }
    let input = json!({"type":"File","value":format!("file://{file}")});
    let digest = hex::encode(Sha256::digest(format!(
        r#"{{"type":"File","value":"file://{file}"}}"#
    )));
    let origin = json!({"kind":"human","value_sha256":digest,"reference":"https://private.invalid",
        "resource":{"reference":format!("file://{file}"),"checksum":checksum,
           "conversion":{"method":"pdf_page","page":2,"source":{"reference":format!("file://{source}")}}}});
    sqlx::query("UPDATE public.process_runs SET launch_snapshot=$2,input=$3,input_provenance=$4 WHERE id=$1")
        .bind(run).bind(json!({"definition":{"graph":{"nodes":[{"kind":"start","inputs":["scan"]},{"kind":"start","inputs":["other"]}]}}}))
        .bind(json!({"scan":input})).bind(json!({"scan":origin})).execute(&mut *tx).await?;
    assert!(runs::authorize(&mut tx, viewer, run).await.is_ok());
    for (agent, name) in [(viewer, "scan"), (owner, "other")] {
        for metadata in [true, false] {
            assert!(matches!(
                fetch(&mut tx, agent, run, name, metadata).await,
                Err(CapabilityError::Forbidden)
            ));
        }
    }
    assert_eq!(
        fetch(&mut tx, owner, run, "scan", true).await.unwrap(),
        json!({"name":"scan"})
    );
    let visible = fetch(&mut tx, owner, run, "scan", false).await.unwrap();
    assert_eq!(visible["current"]["accessible"], false);
    assert!(!visible.to_string().contains("private.invalid"));
    assert_eq!(
        visible["current"]["resource"]["conversion"]["source"]["reference"],
        format!("file://{source}")
    );

    for id in [source, file] {
        sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let hidden = fetch(&mut tx, owner, run, "scan", false).await.unwrap();
        let resource = &hidden["current"]["resource"];
        let redacted = if id == source {
            &resource["conversion"]["source"]
        } else {
            resource
        };
        assert_eq!(redacted, &json!({"accessible":false}));
        assert!(!hidden.to_string().contains(&id.to_string()));
    }
    for stale in [
        json!({"scan":{"type":"date","value":"2000-02-29"}}),
        json!({}),
    ] {
        sqlx::query("UPDATE public.process_runs SET input=$2 WHERE id=$1")
            .bind(run)
            .bind(stale)
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            fetch(&mut tx, owner, run, "scan", false).await.unwrap(),
            json!({"name":"scan","current":null,"historical":false})
        );
    }
    verify_document(&mut tx, owner, run).await?;
    tx.rollback().await
}
