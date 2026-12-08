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
    let url = format!("http://{}/api/datasets", listener.local_addr().unwrap());
    let app = routes().with_state(AppState {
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
    let get = |leaf: &str, token: &str| client.get(format!("{url}/{id}/{leaf}")).bearer_auth(token);
    for leaf in ["sharing", "owner"] {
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

    // Both endpoints are reads; create policy fixtures directly instead of
    // implicitly testing an unported grant mutation.
    for (principal, can_write) in [(reader, false), (admin, true)] {
        sqlx::query(
            "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
            SELECT $1,share_id,$2,$3 FROM public.documents WHERE id=$4",
        )
        .bind(Uuid::new_v4())
        .bind(principal)
        .bind(can_write)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    }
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
    let frozen = value(
        client
            .patch(format!("{url}/{id}"))
            .bearer_auth(&owner_token)
            .header("content-type", "application/json")
            .body(json!({"expected_lock_version":1,"read_only":true}).to_string())
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(frozen["lock_version"], 2);
    let policy = value(
        get("sharing", &owner_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(policy["lock_version"], 2);
    assert_eq!(policy["can_manage"], false);
    assert_eq!(policy["options"], json!([]));
    let closed = value(
        get("owner", &admin_token).send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(closed["options"], json!([]));
    sqlx::query("DELETE FROM public.share_grants WHERE user_id=$1 AND share_id=(SELECT share_id FROM public.documents WHERE id=$2)")
        .bind(reader).bind(id).execute(&pool).await.unwrap();
    for leaf in ["sharing", "owner"] {
        assert_eq!(
            get(leaf, &reader_token).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    server.abort();
}
