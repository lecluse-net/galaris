use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_service_catalogue_opens_installed_services_without_exposing_credentials() {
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
    let marker = Uuid::new_v4();
    let owner = user(&pool, &format!("services-reader-{marker}")).await;
    let readers = [
        role(&pool, &format!("services-read-{marker}"), &["SERVICE_ACCESS"]).await,
        role(&pool, &format!("services-edit-{marker}"), &["SERVICE_EDIT"]).await,
    ];
    let wrong = role(&pool, &format!("services-denial-{marker}"), &["PERMISSION_ACCESS"]).await;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true),($1,$3,false),($1,$4,false)")
        .bind(owner.id).bind(readers[0]).bind(readers[1]).bind(wrong).execute(&pool).await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let readers = readers.map(|role| owner.token(role, &key));
    let denied = owner.token(wrong, &key);
    let code = format!("fixture-service-opening-{marker}");
    let agent_code = format!("service-read-{}", marker.simple());
    let stored_secret = encryption.encrypt("synthetic encrypted password");
    let service_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema,mcp_config,listener_config,global_params,work_config)
         VALUES($1,'Synthetic installed service','Synthetic fixture',$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(&code)
    .bind(json!({"params": {
        "region": {"default":"us"}, "token": {"default":"synthetic legacy token default"},
        "services.management_scope": {"default":"team"}
    }}))
    .bind(json!({"type":"http","url":"https://mcp.example.invalid","auth":{"type":"bearer","param":"token","token_static":"synthetic legacy static token","access_token":"synthetic private extra field"},"headers":{"X-Private":"synthetic legacy header","X-Reference":"${connection:token}"},"env":{"TOKEN":"synthetic legacy environment"}}))
    .bind(json!({"connection_key":"account","token":"synthetic legacy listener token"}))
    .bind(json!({
        "region":{"value":"eu","forced":true}, "token":{"value":stored_secret,"forced":true},
        "services.management_scope":{"value":"team","forced":true}
    }))
    .bind(json!({"label":"Synthetic template","objective":"<p>Open the fixture.</p>"}))
    .fetch_one(&pool).await.unwrap();
    sqlx::query("WITH title AS (INSERT INTO titles(label,gender) VALUES('Synthetic service owner','N') RETURNING id),
        agent AS (INSERT INTO agents(user_id,title_id,code,first_name,last_name)
                  SELECT $1,id,$2,'Synthetic','Service' FROM title RETURNING id)
        INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
        SELECT $3,id,true,0 FROM agent UNION ALL SELECT $3,id,false,NULL FROM agent")
        .bind(owner.id).bind(agent_code).bind(service_id).execute(&pool).await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/services", listener.local_addr().unwrap());
    let detail_url = format!("{url}/{service_id}");
    let params_url = format!("{detail_url}/global-params");
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption.clone()),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::services::routes().with_state(state))
            .await
            .unwrap();
    });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();

    for endpoint in [&url, &detail_url, &params_url] {
        assert_eq!(client.get(endpoint.as_str()).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(get(client, endpoint, &denied).await.0, StatusCode::FORBIDDEN);
    }
    for authorized in &readers {
        let (status, list) = get(client, &url, authorized).await;
        assert_eq!(status, StatusCode::OK, "{list:?}");
        let mut row = list.as_array().unwrap().iter()
            .find(|row| row["code"] == code).expect("installed service in catalogue").clone();
        assert_eq!(row["connection_count"], 2);
        row.as_object_mut().unwrap().remove("connection_count");
        let (status, detail) = get(client, &detail_url, authorized).await;
        assert_eq!(status, StatusCode::OK, "{detail:?}");
        assert_eq!(detail, row);
        assert_eq!(detail["capabilities"], json!(["http.mcp", "webhook.listener"]));
        assert_eq!(detail["has_function_permissions"], true);
        assert_eq!(detail["mcp_config"]["auth"]["token_static_configured"], true);
        assert_eq!(detail["mcp_config"]["headers"]["X-Private"], "********");
        assert_eq!(detail["mcp_config"]["headers"]["X-Reference"], "${connection:token}");
        assert_eq!(detail["mcp_config"]["env"]["TOKEN"], "********");
        assert_eq!(detail["listener_config"]["token_configured"], true);
        assert_eq!(detail["connection_schema"]["params"]["token"]["type"], "password");
        assert_eq!(detail["connection_schema"]["params"]["token"]["default"], "");
        assert_eq!(detail["work_config"]["objective"], "<p>Open the fixture.</p>");
        assert!(!detail.to_string().contains("synthetic legacy"));
        assert!(!detail.to_string().contains("synthetic private"));
        assert!(!detail.to_string().contains(&stored_secret));
        let (status, params) = get(client, &params_url, authorized).await;
        assert_eq!(status, StatusCode::OK, "{params:?}");
        assert_eq!(params["service_id"], service_id);
        assert_eq!(params["params"], detail["global_params"]);
        assert_eq!(params["params"]["token"], json!({"value":null,"configured":true,"secret":true,"forced":true}));
        assert_eq!(params["params"]["region"], json!({"value":"eu","configured":true,"secret":false,"forced":true}));
        assert!(params["params"].get("services.management_scope").is_none());
    }
    assert_eq!(get(client, &format!("{url}/-1"), &readers[0]).await.0, StatusCode::NOT_FOUND);
    let update = |token: &str, params: Value| {
        client.put(&params_url).bearer_auth(token).json(&json!({"params":params}))
    };
    let change = json!({"region":{"value":"us"}, "token":{"value":"********"}});
    assert_eq!(
        update(&readers[0], change.clone()).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update(&readers[1], json!({
            "region":{"value":"us"}, "services.management_scope":{"value":"all"}
        })).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (_, unchanged) = get(client, &params_url, &readers[0]).await;
    assert_eq!(unchanged["params"]["region"]["value"], "eu");
    let saved: Value = update(&readers[1], change).send().await.unwrap()
        .error_for_status().unwrap().json().await.unwrap();
    assert_eq!(saved["params"]["token"], json!({
        "value":null,"configured":true,"secret":true,"forced":false
    }));
    let (_, reopened) = get(client, &detail_url, &readers[0]).await;
    assert_eq!(reopened["global_params"], saved["params"]);
    assert_eq!(reopened["global_params"]["region"]["value"], "us");
    let stored: String = sqlx::query_scalar(
        "SELECT global_params #>> '{token,value}' FROM public.services WHERE id=$1"
    ).bind(service_id).fetch_one(&pool).await.unwrap();
    assert_eq!(stored, stored_secret);
    server.abort();
}
