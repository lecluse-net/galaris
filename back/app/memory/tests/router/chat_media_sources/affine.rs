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
    let code = format!("blob-{}", Uuid::new_v4().simple());
    let mut tx = pool.begin().await?;
    let connection: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema,file_share_config)
            VALUES($1,'Synthetic AFFiNE','',$2,$3) RETURNING id
         ) INSERT INTO public.connections(service_id,agent_id,active)
           SELECT id,$4,true FROM service RETURNING id",
    )
    .bind(&code)
    .bind(json!({"params":{"email":{"type":"string"},"password":{"type":"password"}}}))
    .bind(
        json!({"service":"affine","base_url":format!("http://{}",peer.local_addr()?),
            "param_map":{"email":"email","password":"password"}}),
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'email','fixture@example.test'),($1,'password',$2),($1,'services.fileindexing','known_uris')")
        .bind(connection).bind(encryption.encrypt("synthetic")).execute(&mut *tx).await?;
    let uri = format!("{code}://space/blob/key%3D");
    bind_catalogue(&mut tx, node, connection, &uri).await?;
    bind_catalogue(&mut tx, node, connection, &format!("{code}://space/unmatched")).await?;
    tx.commit().await?;

    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let reads = Arc::new(AtomicUsize::new(0));
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let seen = seen.clone();
        let reads = reads.clone();
        async move {
            match request.uri().path() {
                "/api/auth/sign-in" => {
                    assert_eq!(request.method().as_str(), "POST");
                    seen.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        [("set-cookie", "session=synthetic; Path=/; HttpOnly")],
                    )
                }
                "/api/workspaces/space/blobs/unmatched" => (StatusCode::OK, [("content-type", "text/html")]),
                "/api/workspaces/space/blobs/key=" => {
                    assert_eq!(request.headers()["cookie"], "session=synthetic");
                    let status = if reads.fetch_add(1, Ordering::SeqCst) == 1 {
                        StatusCode::UNAUTHORIZED
                    } else {
                        StatusCode::OK
                    };
                    (status, [("content-type", "image/png")])
                }
                _ => (StatusCode::NOT_FOUND, [("content-type", "text/plain")]),
            }
        }
    });
    let server = tokio::spawn(async move { axum::serve(peer, app).await });
    let read = || async {
        client
            .post(endpoint)
            .bearer_auth(token)
            .json(&json!({"agent_id":agent,"keyword":CATALOGUE}))
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    let admitted = read().await?;
    assert_eq!(admitted["hits"][0]["item"]["urls"], json!([uri]), "{admitted}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(read().await?["hits"], json!([]));
    let renewed = read().await?;
    assert_eq!(renewed["hits"][0]["item"]["urls"], json!([uri]));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    assert_eq!(read().await?["hits"], json!([]));
    server.abort();
    Ok(())
}
