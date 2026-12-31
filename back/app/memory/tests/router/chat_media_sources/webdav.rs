use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) async fn exercise(
    pool: &sqlx::PgPool,
    agent: i32,
    node: Uuid,
    encryption: &Encryption,
    client: &reqwest::Client,
    endpoint: &str,
    token: &str,
) -> TestResult<()> {
    let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/cloud", peer.local_addr()?);
    let code = format!("dav-{}", Uuid::new_v4().simple());
    let mut tx = pool.begin().await?;
    let connection: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema,file_share_config)
            VALUES($1,'Synthetic WebDAV','',$2,$3) RETURNING id
         )
         INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$4,true FROM service RETURNING id",
    )
    .bind(&code)
    .bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password"}}}))
    .bind(json!({"service":option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture"),"base_url":base,"param_map":{"login":"login","password":"password"}}))
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'login','alice'),($1,'password',$2),($1,'services.fileindexing','recursive')",
    )
    .bind(connection)
    .bind(encryption.encrypt("fixture"))
    .execute(&mut *tx)
    .await?;
    let uri = format!("{code}://demo/a%20b.txt");
    bind_catalogue(&mut tx, node, connection, &uri).await?;
    let digest = crate::app::memory::projection::digest("synthetic bytes");
    let analysis = media_item(&mut tx, agent, "WebDAV analysis", json!({(&uri):digest})).await?;
    sqlx::query("UPDATE public.memory_items SET keywords=$2 WHERE id=$1")
        .bind(analysis)
        .bind(json!(["dav-analysis"]))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let db = pool.clone();
    let peer_app = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let db = db.clone();
        let seen = seen.clone();
        async move {
            assert_eq!(request.headers()["authorization"], "Basic YWxpY2U6Zml4dHVyZQ==");
            assert_eq!(
                request.uri().path(),
                "/cloud/remote.php/dav/files/alice/demo/a%20b.txt"
            );
            let call=seen.fetch_add(1, Ordering::SeqCst);
            if request.method().as_str()=="GET" {
                let revision=if call==5 {"changed"} else {"current"};
                let body=if call==7 {"different bytes"} else {"synthetic bytes"};
                return (StatusCode::OK,[("etag",revision)],body.to_owned());
            }
            assert_eq!(request.method().as_str(), "PROPFIND");
            assert_eq!(request.headers()["depth"], "0");
            let path = match call {
                1 => "/cloud/remote.php/dav/files/other/demo/a%20b.txt",
                8 => {
                    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
                        .bind(connection)
                        .execute(&db)
                        .await
                        .unwrap();
                    request.uri().path()
                }
                _ => request.uri().path(),
            };
            (
                StatusCode::MULTI_STATUS,
                [("content-type","application/xml")],
                format!(
                    r#"<d:multistatus xmlns:d="DAV:"><d:response>
                <d:href>{path}</d:href><d:propstat><d:prop><d:resourcetype/><d:getetag>current</d:getetag></d:prop>
                <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#
                ),
            )
        }
    });
    let server = tokio::spawn(async move { axum::serve(peer, peer_app).await });
    let read = || async {
        client
            .post(endpoint)
            .bearer_auth(token)
            .json(&json!({"agent_id":agent,"keyword":CATALOGUE,"query":"","hybrid":true}))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    let admitted = read().await?;
    assert_eq!(admitted["hits"][0]["item"]["id"], json!(node), "{admitted}");
    assert_eq!(admitted["hits"][0]["item"]["urls"], json!([uri]));
    assert_eq!(read().await?["hits"], json!([]));
    // Same bytes under a changed revision and different bytes under the
    // same revision both invalidate an existing analysis.
    for visible in [true, false, false] {
        let page = client
            .post(endpoint)
            .bearer_auth(token)
            .json(&json!({"agent_id":agent,"keyword":"dav-analysis","query":"","hybrid":true}))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        if visible {
            assert_eq!(page["hits"][0]["item"]["id"], json!(analysis), "{page}");
        } else {
            assert_eq!(page["hits"], json!([]));
        }
    }
    for _ in 0..2 {
        assert_eq!(read().await?["hits"], json!([]));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 9);
    server.abort();
    Ok(())
}
