use super::*;
mod native;

async fn session(pool: &PgPool, user: i32, key: &str) -> String {
    let (email,role):(String,i32)=sqlx::query_as("SELECT u.email,a.role_id FROM public.users u JOIN public.assignments a ON a.user_id=u.id WHERE u.id=$1").bind(user).fetch_one(pool).await.unwrap();
    jsonwebtoken::encode(&jsonwebtoken::Header::default(), &json!({"sub":email,"user_id":user,"role_id":role,"exp":chrono::Utc::now().timestamp()+120}),&jsonwebtoken::EncodingKey::from_secret(key.as_bytes())).unwrap()
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL rust_test after DbAdmin"]
async fn postgres_skill_service_generation_authorizes_and_replays_one_work() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (manager, permanent) = user(
        &pool,
        &[
            "SERVICE_EDIT",
            "WORK_EDIT",
            "SKILL_EDIT",
            "AGENT_MANAGE_ALL",
            "PERMISSION_DECIDE",
        ],
    )
    .await;
    let (editor, _) = user(&pool, &["SERVICE_EDIT", "WORK_EDIT", "AGENT_MANAGE_ALL"]).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = std::sync::Arc::new(
        crate::core::params::crypto::Encryption::from_master_key(Some(&master), false).unwrap(),
    );
    let key = crate::core::params::auth_key(&pool, &encryption)
        .await
        .unwrap();
    let jwt = session(&pool, manager, &key).await;
    let denied = session(&pool, editor, &key).await;
    let app = coexist_routes()
        .nest("/native", routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: Some(encryption.clone()),
            shutdown: CancellationToken::new(),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let code = format!("support-{}", Uuid::new_v4().simple());
    let id:i32=sqlx::query_scalar("INSERT INTO public.services(code,label,description,connection_schema,catalog) VALUES($1,'Support <galaris://skill/unrelated/SKILL.md>','','{}',$2) RETURNING id")
        .bind(&code).bind(json!({"documentation":"https://docs.example.test/openapi.json?token=synthetic-secret"})).fetch_one(&pool).await.unwrap();
    let url = format!("http://{address}/api/services/{id}/generate-skill");
    let operation = Uuid::new_v4();
    let body = json!({"operation_id":operation});
    for (token, status) in [
        (&permanent, StatusCode::FORBIDDEN),
        (&denied, StatusCode::FORBIDDEN),
        (&jwt, StatusCode::CONFLICT),
    ] {
        let result = call(&client, Method::POST, &url, Some(token), Some(body.clone())).await;
        assert_eq!(result.0, status, "{}", result.1);
    }
    sqlx::query("UPDATE public.services SET rest_config=$2 WHERE id=$1")
        .bind(id)
        .bind(json!({"base_url":"https://api.example.test/private-path"}))
        .execute(&pool)
        .await
        .unwrap();
    let assistant = agent(&pool, manager).await;
    let previous = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='galaris.agent_id'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.params(name,value) VALUES('galaris.agent_id',$1) ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .bind(assistant.to_string()).execute(&pool).await.unwrap();
    sqlx::query("UPDATE public.agents SET deleted_at=now() WHERE id=$1")
        .bind(assistant)
        .execute(&pool)
        .await
        .unwrap();
    let archived = call(&client, Method::POST, &url, Some(&jwt), Some(body.clone())).await;
    sqlx::query("UPDATE public.agents SET deleted_at=NULL WHERE id=$1")
        .bind(assistant)
        .execute(&pool)
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        call(&client, Method::POST, &url, Some(&jwt), Some(body.clone())),
        call(&client, Method::POST, &url, Some(&jwt), Some(body.clone()))
    );
    use futures_util::FutureExt;
    let native = std::panic::AssertUnwindSafe(native::exercise(
        &pool,
        &client,
        &format!("http://{address}/native/api/services"),
        &jwt,
        assistant,
        id,
        &code,
        manager,
        &encryption,
    ))
    .catch_unwind()
    .await;
    server.abort();
    if let Some(value) = previous {
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='galaris.agent_id'")
            .bind(value)
            .execute(&pool)
            .await
            .unwrap();
    } else {
        sqlx::query("DELETE FROM public.params WHERE name='galaris.agent_id'")
            .execute(&pool)
            .await
            .unwrap();
    }
    let identity = format!("galaris:work:{assistant}:service-skill:{id}:{manager}:{operation}");
    let work = Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.as_bytes());
    assert_eq!(archived.0, StatusCode::CONFLICT, "{}", archived.1);
    assert_eq!(first, (StatusCode::ACCEPTED, json!({"work_id":work})));
    assert_eq!(first, second);
    let (owner, requester, objective, data): (i32, i32, String, Value) = sqlx::query_as(
        "SELECT agent_id,requester_user_id,objective,data FROM public.work WHERE id=$1",
    )
    .bind(work)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((owner, requester), (assistant, manager));
    assert!(!objective.contains("synthetic-secret") && !objective.contains("private-path"));
    let grants = data["execution_scope"]["grants"].as_array().unwrap();
    assert_eq!(grants.len(), 1);
    assert_eq!(
        grants[0]["target"],
        format!("galaris://skill/service-{code}/SKILL.md")
    );
    assert_eq!(grants[0]["capability"], "*");
    if let Err(failure) = native {
        std::panic::resume_unwind(failure);
    }
}
