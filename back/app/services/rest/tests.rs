use super::*;
use serde_json::json;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_services_rest_requires_one_live_account_and_forced_credentials()
-> Result<(), Box<dyn std::error::Error>> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let key = Encryption::from_master_key(Some("synthetic-rest"), true)?;
    let code = format!("rest-{}", uuid::Uuid::new_v4().simple());
    let agent:i32=sqlx::query_scalar("WITH owner AS (
        INSERT INTO public.users (email,hashed_password,is_active) VALUES ($1,'synthetic',true) RETURNING id),
        title AS (INSERT INTO public.titles (label,gender) VALUES ('Fixture','N') RETURNING id)
        INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
        SELECT $2,owner.id,title.id,'Fixture','REST' FROM owner,title RETURNING id")
        .bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&mut *tx).await?;
    let service:i32=sqlx::query_scalar("INSERT INTO public.services(code,label,description,connection_schema,global_params,rest_config)
        VALUES($1,'Synthetic API','',$2,$3,$4) RETURNING id")
        .bind(&code).bind(json!({"params":{"api_url":{"type":"string"},"api_token":{"type":"password"}}}))
        .bind(json!({"api_url":{"value":"https://synthetic.invalid/api"},"api_token":{"forced":true,"value":key.encrypt("forced")}}))
        .bind(json!({"base_url":"${connection:api_url}","auth":{"type":"bearer"}})).fetch_one(&mut *tx).await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active,singleton_key)
        VALUES($1,$2,true,NULL) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'api_token',$2)")
        .bind(connection).bind(key.encrypt("local")).execute(&mut *tx).await?;
    let form = json!({"method":"POST","form":{"tags":["a & b","é"]}});
    let request = prepare(&mut tx, Some(&key), agent, &code, &form)
        .await
        .unwrap()
        .request;
    assert_eq!(request.url().path(), "/api/");
    assert_eq!(
        request.headers()["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        request.body().unwrap().as_bytes().unwrap(),
        b"tags=a+%26+b&tags=%C3%A9"
    );
    let input = json!({"path":"/records","headers":{"Authorization":"caller"}});
    assert!(matches!(
        prepare(&mut tx, None, agent, &code, &input).await,
        Err(Error::Rejected)
    ));
    let request = prepare(&mut tx, Some(&key), agent, &code, &input)
        .await
        .unwrap()
        .request;
    assert_eq!(
        request.url().as_str(),
        "https://synthetic.invalid/api/records"
    );
    assert_eq!(request.headers()["authorization"], "Bearer forced");
    sqlx::query("UPDATE public.services SET global_params=jsonb_set(global_params,'{api_token,forced}','false') WHERE id=$1")
        .bind(service).execute(&mut *tx).await?;
    assert_eq!(
        prepare(&mut tx, Some(&key), agent, &code, &input)
            .await
            .unwrap()
            .request
            .headers()["authorization"],
        "Bearer local"
    );
    sqlx::query("INSERT INTO public.connections (service_id,agent_id,active,singleton_key) VALUES($1,$2,true,NULL)")
        .bind(service).bind(agent).execute(&mut *tx).await?;
    assert!(matches!(
        prepare(&mut tx, Some(&key), agent, &code, &input).await,
        Err(Error::Denied)
    ));
    sqlx::query("UPDATE public.connections SET active=false WHERE service_id=$1")
        .bind(service)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        prepare(&mut tx, Some(&key), agent, &code, &input).await,
        Err(Error::Denied)
    ));
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn services_rest_preserves_http_status_without_redirect_or_secret() {
    use axum::{
        Json, Router,
        body::Bytes,
        http::{HeaderMap, StatusCode, Uri},
        routing::{get, post},
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api", listener.local_addr().unwrap());
    let router = Router::new()
        .route(
            "/api/records",
            post(|uri: Uri, headers: HeaderMap, body: Bytes| async move {
                assert_eq!(headers["content-type"], "application/json");
                assert_eq!(headers["x-account"], "synthetic");
                assert_eq!(&body[..], b"null");
                assert_eq!(
                    uri.query(),
                    Some("filter=a&filter=b&api_key=synthetic%2Fvalue+1")
                );
                (
                    StatusCode::FOUND,
                    [
                        ("location", "/api/large"),
                        ("set-cookie", "private"),
                        ("authorization", "private"),
                        ("x-test", "synthetic/value 1"),
                    ],
                    Json(json!({"synthetic/value 1":[uri.query(),"synthetic%2Fvalue%201"]})),
                )
            }),
        )
        .route("/api/large", get(|| async { "too large" }))
        .route(
            "/api/slow",
            get(|| async {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                "late"
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let config = configuration_fields::rest(
        &json!({"base_url":base,"auth":{"type":"query"},"header_params":{"X-Account":"login"}}),
    )
    .unwrap();
    let params = BTreeMap::from([
        ("login".into(), "synthetic".into()),
        ("api_token".into(), "synthetic/value 1".into()),
    ]);
    let input = json!({"method":"POST","path":"records","params":{"filter":["a","b"],"api_key":"caller"},"headers":{"x-account":"caller"},"json_body":null});
    let result = request::build(&config, &params, BTreeSet::new(), &input)
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(result["status_code"], 302);
    assert_eq!(result["headers"]["x-test"], "[redacted]");
    assert!(
        result["headers"].get("set-cookie").is_none()
            && result["headers"].get("authorization").is_none()
    );
    assert_eq!(
        result["body"],
        json!({"[redacted]":["filter=a&filter=b&api_key=[redacted]","[redacted]"]})
    );
    for path in ["large", "slow"] {
        let config = configuration_fields::rest(
            &json!({"base_url":base,"timeout":1,"max_response_bytes":5}),
        )
        .unwrap();
        let pending =
            request::build(&config, &params, BTreeSet::new(), &json!({"path":path})).unwrap();
        assert!(matches!(pending.send().await, Err(Error::Unknown)));
    }
    server.abort();
}

#[test]
fn services_rest_rejects_non_relative_targets_and_transport_overrides() {
    let config =
        configuration_fields::rest(&json!({"base_url":"https://synthetic.invalid/api"})).unwrap();
    let valid =
        |input: Value| request::build(&config, &BTreeMap::new(), BTreeSet::new(), &input).is_some();
    assert!(valid(json!({})));
    assert!(valid(json!({"path":"path/".repeat(2000)})));
    assert!(valid(json!({"path":"%FF"})));
    let encoded = |suffix: &str| format!("%{}{suffix}", "25".repeat(12));
    assert!(valid(json!({"path":encoded("61")})));
    assert!(!valid(json!({"path":encoded("2e./escape")})));
    for path in [
        "https://other.invalid",
        "//other.invalid",
        "../secret",
        "%252e%252e/secret",
        "%2f%2fother.invalid",
        "a\\b",
        "x?token=y",
        "x#fragment",
        "a%00b",
    ] {
        assert!(!valid(json!({"path":path})));
    }
    for name in ["Host", "Content-Length", "connection", "Transfer-Encoding"] {
        assert!(!valid(json!({"headers":{(name):"override"}})));
    }
    assert!(!valid(json!({"json_body":null,"text_body":"text"})));
    assert!(!valid(json!({"method":"CONNECT"})));
}

#[test]
fn services_rest_account_headers_override_the_request_and_redact_echoes() {
    let params = BTreeMap::from([
        ("login".into(), "api".into()),
        ("password".into(), "test".into()),
        ("api_token".into(), "synthetic-key".into()),
    ]);
    for (mode, header, expected, hidden) in [
        (
            "basic",
            "authorization",
            "Basic YXBpOnRlc3Q=",
            "YXBpOnRlc3Q=",
        ),
        ("header", "x-api-key", "synthetic-key", "synthetic-key"),
    ] {
        let config = configuration_fields::rest(
            &json!({"base_url":"https://synthetic.invalid","auth":{"type":mode}}),
        )
        .unwrap();
        let pending = request::build(
            &config,
            &params,
            BTreeSet::new(),
            &json!({"headers":{(header):"caller"}}),
        )
        .unwrap();
        assert_eq!(pending.request.headers()[header], expected);
        assert!(pending.secrets.unwrap().is_match(hidden));
    }
}
