use super::*;
use crate::core::crypto::Encryption;
use axum::{extract::Request, response::IntoResponse};
use std::sync::Arc;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_multimedia_connected_repair_requires_current_account_and_exact_bytes() {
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
    let (owner, token) = actor(&pool, Some("SERVICE_EDIT")).await;
    let key =
        Arc::new(Encryption::from_master_key(Some(&Uuid::new_v4().to_string()), false).unwrap());
    let (api, server) = start(
        router::routes()
            .merge(crate::app::file_share::routes())
            .with_state(AppState {
                pool: pool.clone(),
                encryption: Some(key.clone()),
                secure_cookies: false,
                shutdown: CancellationToken::new(),
            }),
    )
    .await;
    let client = provider_resources::client().unwrap();
    for protocol in ["affine", option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture")] {
        let run = insert_run(
            &pool,
            owner,
            json!({"provider_state":"success","output_count":1}),
        )
        .await;
        let receipt = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO multimedia_output_receipts(id,generation_id,ordinal,external_id,media_type,
                content,delivery_started,delivery_attempts)
             VALUES($1,$2,0,'synthetic','audio/mpeg',$3,true,1)",
        )
        .bind(receipt)
        .bind(run)
        .bind(b"ID3synthetic".as_slice())
        .execute(&pool)
        .await
        .unwrap();
        let code = format!("proof-{}", Uuid::new_v4().simple());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let id: i32 = sqlx::query_scalar(
            "WITH service AS (
                INSERT INTO services(code,label,description,connection_schema,file_share_config)
                VALUES($1,'Synthetic file account','',$2,$3) RETURNING id
             )
             INSERT INTO connections(service_id,agent_id,active)
             SELECT service.id,g.agent_id,true FROM service,multimedia_generations g WHERE g.id=$4
             RETURNING id",
        )
        .bind(&code)
        .bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password"}}}))
        .bind(json!({"service":protocol,"base_url":base,
            "param_map":{"login":"login","email":"login","password":"password"}}))
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO connection_params(connection_id,param_name,param_value)
                     VALUES ($1,'login','alice'),($1,'password',$2)",
        )
        .bind(id)
        .bind(key.encrypt("fixture"))
        .execute(&pool)
        .await
        .unwrap();
        let db = pool.clone();
        let provider =
            Router::new().fallback(move |request: Request| {
                let db = db.clone();
                async move {
                    let path = request.uri().path();
                    if path == "/api/auth/sign-in" {
                        return ([("set-cookie", "session=fixture; Path=/")], "").into_response();
                    }
                    if protocol == "affine" {
                        assert_eq!(request.headers()["cookie"], "session=fixture");
                        assert!(path.starts_with("/api/workspaces/album/blobs/"));
                    } else {
                        assert_eq!(
                            request.headers()["authorization"],
                            "Basic YWxpY2U6Zml4dHVyZQ=="
                        );
                        if path == "/remote.php/dav/files/alice/album" {
                            assert_eq!(request.headers()["depth"], "1");
                            return (StatusCode::MULTI_STATUS, format!(
                                r#"<d:multistatus xmlns:d="DAV:">
                                <d:response><d:href>{path}</d:href><d:propstat><d:prop>
                                <d:resourcetype><d:collection/></d:resourcetype></d:prop>
                                <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
                                <d:response><d:href>{path}/recording</d:href><d:propstat><d:prop>
                                <d:resourcetype/><d:getcontentlength>12</d:getcontentlength></d:prop>
                                <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
                                </d:multistatus>"#
                            )).into_response();
                        }
                        assert!(path.starts_with("/remote.php/dav/files/alice/album/"));
                        if request.method().as_str() == "PROPFIND" {
                            return (StatusCode::MULTI_STATUS, format!(
                            r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>{path}</d:href>
                            <d:propstat><d:prop><d:resourcetype/></d:prop>
                            <d:status>HTTP/1.1 200 OK</d:status></d:propstat>
                            </d:response></d:multistatus>"#
                        )).into_response();
                        }
                    }
                    if path.ends_with("revoked") {
                        sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                            .bind(id)
                            .execute(&db)
                            .await
                            .unwrap();
                    }
                    match path.rsplit('/').next().unwrap() {
                        "wrong" => "ID3different",
                        "long" => "ID3synthetic excess",
                        _ => "ID3synthetic",
                    }
                    .into_response()
                }
            });
        let peer = tokio::spawn(async move { axum::serve(listener, provider).await });
        let agent: i32 = sqlx::query_scalar("SELECT agent_id FROM connections WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        let browse = |action: &str, path: &str| {
            client.get(format!("{api}/api/file-share/browser/{action}?agent_id={agent}&uri={code}://album/{path}"))
                .bearer_auth(&token)
        };
        if protocol == "affine" {
            assert_eq!(
                browse("content", "recording")
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
            sqlx::query(
                "INSERT INTO role_privileges(role_id,privilege_id)
                SELECT a.role_id,p.id FROM assignments a CROSS JOIN privileges p
                WHERE a.user_id=$1 AND p.code='FILE_ACCESS'",
            )
            .bind(owner)
            .execute(&pool)
            .await
            .unwrap();
        } else {
            for (action, path, pointer) in [
                ("entries", "", "/entries/0/uri"),
                ("search", "&query=record", "/hits/0/resource/uri"),
                ("info", "recording", "/uri"),
            ] {
                let result = browse(action, path)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap();
                let body: Value = serde_json::from_slice(&result.bytes().await.unwrap()).unwrap();
                assert_eq!(
                    body.pointer(pointer),
                    Some(&json!(format!("{code}://album/recording")))
                );
            }
        }
        let slice = browse("content", "recording&preview=false")
            .header("range", "bytes=1-2")
            .send()
            .await
            .unwrap();
        assert_eq!(slice.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(&slice.bytes().await.unwrap()[..], b"D3");
        let repair = |file: &str| {
            client.post(format!("{api}/api/multimedia/runs/{run}/deliveries/{receipt}/resolve"))
                .bearer_auth(&token)
                .header("content-type","application/json")
                .body(json!({"attempt_number":1,"decision":"attach","uri":format!("{code}://album/{file}"),
                    "evidence":"Verified the remote recording."}).to_string())
                .send()
        };
        for file in ["wrong", "long", "revoked", "recording"] {
            assert_eq!(repair(file).await.unwrap().status(), StatusCode::CONFLICT);
        }
        assert_eq!(
            browse("content", "recording")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        sqlx::query("UPDATE connections SET active=true WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(repair("recording").await.unwrap().status(), StatusCode::OK);
        peer.abort();
        assert_eq!(repair("recording").await.unwrap().status(), StatusCode::OK);
        assert_eq!(
            store::list_receipts(&pool, run).await.unwrap()[0].uri,
            Some(format!("{code}://album/recording"))
        );
    }
    server.abort();
}
