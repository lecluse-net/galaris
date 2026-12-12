use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_dataset_sharing_and_owner_reads_keep_hidden_candidates_out_of_the_response() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (owner, owner_token) = user(&pool, &["DATASET_EDIT"]).await;
    let (reader, reader_token) = user(&pool, &["DATASET_READ"]).await;
    let (admin, admin_token) = user(&pool, &["DATASET_ADMIN"]).await;
    let (_, unprivileged_token) = user(&pool, &[]).await;
    let marker = Uuid::new_v4().simple().to_string();
    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES($1,'X') RETURNING id")
            .bind(format!("Synthetic sharing {marker}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_profiles(code,label,created_at,updated_at)
        VALUES($1,'Synthetic Dataset options',now(),now()) RETURNING id",
    )
    .bind(format!("dataset-sharing-{marker}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut agents = Vec::new();
    for (manager, label) in [(owner, "Owned"), (reader, "Outside"), (admin, "Admin")] {
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents(user_id,title_id,first_name,last_name,code,profile_id)
            VALUES($1,$2,'Synthetic',$3,$4,$5) RETURNING id",
        )
        .bind(manager)
        .bind(title)
        .bind(label)
        .bind(format!("ds-{label}-{marker}"))
        .bind(profile)
        .fetch_one(&pool)
        .await
        .unwrap();
        agents.push(id);
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let url = format!("{origin}/api/datasets");
    let reads = format!("{origin}/coexist/api/datasets");
    let app = routes()
        .nest("/coexist", coexist_routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: None,
            shutdown: CancellationToken::new(),
        });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let created = value(
        client
            .post(&url)
            .bearer_auth(&owner_token)
            .header("content-type", "application/json")
            .body(json!({"title":"Synthetic owner options","content":"{\"survey\":1}"}).to_string())
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    // Keep content writes on the standalone API while exercising the same data
    // through the coexistence router, including live access revocation.
    let get = |leaf: &str, token: &str| client.get(format!("{reads}/{id}/{leaf}")).bearer_auth(token);
    let detail = || client.get(format!("{reads}/{id}")).bearer_auth(&reader_token);
    let facets = || client.get(format!("{reads}/library/facets")).bearer_auth(&reader_token);
    for path in ["tags", "library/facets"] {
        assert_eq!(
            client
                .get(format!("{reads}/{path}"))
                .bearer_auth(&unprivileged_token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(detail().send().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        client
            .delete(format!("{reads}/{id}?expected_lock_version=1"))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    for leaf in ["sharing", "owner", "attachments"] {
        for token in [&reader_token, &admin_token] {
            assert_eq!(
                get(leaf, token).send().await.unwrap().status(),
                StatusCode::NOT_FOUND
            );
        }
        assert_eq!(
            get(leaf, &unprivileged_token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let owners = value(
        get("owner", &owner_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(owners["owner"]["id"], owner);
    let has_option = |result: &Value, kind: &str, id: i32| {
        result["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["kind"] == kind && entry["id"] == id)
    };
    assert_eq!(owners["current_user_id"], owner);
    assert_eq!(owners["options"].as_array().unwrap().len(), 2);
    assert!(has_option(&owners, "agent", agents[0]));
    assert!(has_option(&owners, "user", owner));
    assert!(!has_option(&owners, "agent", agents[1]));
    let original = value(
        get("sharing", &owner_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(original["can_manage"], true);
    assert_eq!(original["owner"]["id"], owner);
    assert_eq!(original["level"], "private");
    assert_eq!(original["lock_version"], 1);
    assert!(!original["options"].as_array().unwrap().is_empty());

    let update = |path: &str, token: &str, body: Value| {
        let method = if path == "owner" { reqwest::Method::PATCH } else { reqwest::Method::PUT };
        client.request(method, format!("{reads}/{id}/{path}"))
            .bearer_auth(token)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let grant = |version: i32, write: Option<bool>| json!({
        "kind":"user", "principal":reader, "can_write":write, "expected_lock_version":version
    });
    assert_eq!(
        update("sharing", &reader_token, grant(1, Some(true))).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let granted = value(
        update("sharing", &owner_token, grant(1, Some(false))).send().await.unwrap(),
        StatusCode::OK,
    ).await;
    assert_eq!(granted["lock_version"], 2);
    assert_eq!(granted["grants"][0]["user_id"], reader);
    assert_eq!(
        update("sharing", &owner_token, grant(1, None)).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let policy = value(
        update("sharing-level", &owner_token, json!({
            "expected_lock_version":2, "level":"private",
            "grants":[{"kind":"user","id":reader},{"kind":"user","id":admin,"can_write":true}]
        })).send().await.unwrap(),
        StatusCode::OK,
    ).await;
    assert_eq!(policy["lock_version"], 3);
    assert_eq!(policy["grants"].as_array().unwrap().len(), 2);
    let visible = value(detail().send().await.unwrap(), StatusCode::OK).await;
    assert_eq!(visible["content"], created["content"]);
    assert_eq!(visible["can_write"], false);
    let file = Uuid::new_v4();
    let archived = Uuid::new_v4();
    let external = Uuid::new_v4();
    let attached = Uuid::new_v4();
    let digest = hex::encode(Sha256::digest(b"abc"));
    sqlx::query(
        "INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
         VALUES($1,'old.txt','text/plain',3,$2,'disk',$3)",
    )
    .bind(file)
    .bind(&digest)
    .bind(format!("synthetic/{file}"))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.dataset_attachments
         (id,dataset_id,uri,name,media_type,file_id,size_bytes,sha256,created_at,deleted_at)
         VALUES ($1,$2,'file://' || $3::uuid,'old.txt','text/plain',$3,3,$4,'2025-01-02',NULL),
                ($5,$2,'nextcloud://synthetic/item','note','text/plain',NULL,NULL,NULL,'2025-01-01',NULL),
                ($6,$2,'nextcloud://synthetic/old','removed','text/plain',NULL,NULL,NULL,'2024-01-01',now())",
    )
    .bind(attached)
    .bind(id)
    .bind(file)
    .bind(&digest)
    .bind(external)
    .bind(archived)
    .execute(&pool)
    .await
    .unwrap();
    let rename = |token: &str, target: Uuid, name: &str| {
        client
            .patch(format!("{reads}/{id}/attachments/{target}"))
            .bearer_auth(token)
            .header("content-type", "application/json")
            .body(json!({"name":name}).to_string())
    };
    for (token, target, name, status) in [
        (&reader_token, attached, "forbidden.txt", StatusCode::FORBIDDEN),
        (&owner_token, external, "external.txt", StatusCode::UNPROCESSABLE_ENTITY),
        (&owner_token, archived, "deleted.txt", StatusCode::NOT_FOUND),
        (&owner_token, attached, "../bad", StatusCode::UNPROCESSABLE_ENTITY),
        (&owner_token, attached, " renamed.txt ", StatusCode::OK),
    ] {
        assert_eq!(rename(token, target, name).send().await.unwrap().status(), status);
    }
    let attachments = value(
        get("attachments", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        attachments,
        json!([
            {"id":external,"uri":"nextcloud://synthetic/item","name":"note",
                "media_type":"text/plain","size_bytes":null,"sha256":null},
            {"id":attached,"uri":format!("file://{file}"),"name":"renamed.txt",
                "media_type":"text/plain","size_bytes":3,"sha256":digest}
        ])
    );
    let includes_owner = |result: &Value| {
        result["owners"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["kind"] == "user" && entry["id"] == owner)
    };
    assert!(includes_owner(&value(facets().send().await.unwrap(), StatusCode::OK).await));
    let shared = value(
        get("sharing", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(shared["owner"]["id"], owner);
    assert_eq!(shared["can_manage"], false);
    assert_eq!(shared["options"], json!([]));
    assert!(
        shared["grants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == reader && entry["can_write"] == false)
    );
    let readers = value(
        get("owner", &reader_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(readers["owner"]["id"], owner);
    assert_eq!(readers["options"], json!([]));
    let admin_options = value(
        get("owner", &admin_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert!(has_option(&admin_options, "user", reader));
    assert!(has_option(&admin_options, "agent", agents[2]));
    assert!(!has_option(&admin_options, "agent", agents[0]));
    assert!(!has_option(&admin_options, "agent", agents[1]));
    let transfer = |agent: i32| json!({"expected_lock_version":3,"kind":"agent","principal":agent});
    assert_eq!(
        update("owner", &owner_token, transfer(agents[1])).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let transferred = value(
        update("owner", &owner_token, transfer(agents[0])).send().await.unwrap(),
        StatusCode::OK,
    ).await;
    assert_eq!(transferred["owner_agent_id"], agents[0]);
    assert_eq!(transferred["lock_version"], 4);
    assert_eq!(transferred["content"], created["content"]);
    assert_eq!(transferred["revision"], 1);
    let revoked = value(
        update("sharing", &owner_token, grant(4, None)).send().await.unwrap(),
        StatusCode::OK,
    ).await;
    assert!(revoked["grants"].as_array().unwrap().iter().any(|g|
        g["user_id"] == owner && g["can_write"] == true
    ));
    assert_eq!(detail().send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let frozen = value(
        client
            .patch(format!("{url}/{id}"))
            .bearer_auth(&owner_token)
            .header("content-type", "application/json")
            .body(json!({"expected_lock_version":5,"read_only":true}).to_string())
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(frozen["lock_version"], 6);
    let policy = value(
        get("sharing", &owner_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(policy["lock_version"], 6);
    assert_eq!(policy["can_manage"], false);
    assert_eq!(policy["options"], json!([]));
    let closed = value(
        get("owner", &admin_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(closed["options"], json!([]));
    assert_eq!(
        update("sharing", &owner_token, grant(6, Some(false))).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(detail().send().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert!(!includes_owner(&value(facets().send().await.unwrap(), StatusCode::OK).await));
    for leaf in ["sharing", "owner", "attachments"] {
        assert_eq!(
            get(leaf, &reader_token).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    server.abort();
}
