use super::*;
use crate::app::{
    file_share::{
        routes as file_routes,
        test_support::{agent, user},
    },
    inference::transport::provider_transport,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_file_catalogue_respects_live_connections_and_media_cookie_scope() {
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
    let (owner, reader) = user(&pool, &["MEMORY_ACCESS"]).await;
    let (_, outsider) = user(&pool, &["MEMORY_EDIT"]).await;
    let (_, denied) = user(&pool, &["FILE_ACCESS"]).await;
    let agent_id = agent(&pool, owner).await;
    let code = format!("source-{}", Uuid::new_v4().simple());
    let connection: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO public.services(code,label,description,connection_schema)
            VALUES($1,'Synthetic source','','{}') RETURNING id
         ) INSERT INTO public.connections(service_id,agent_id,active)
           SELECT id,$2,true FROM service RETURNING id",
    )
    .bind(&code)
    .bind(agent_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let attachment = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    crate::app::file_share::observe_received_resource(
        &mut tx,
        connection,
        "room/synthetic",
        attachment,
        "Sample.txt",
        "",
    )
    .await
    .unwrap();
    let payload: Value = sqlx::query_scalar(
        "SELECT payload FROM public.file_observation_repairs WHERE connection_id=$1 AND status='pending'"
    ).bind(connection).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(
        payload["result"]["uri"],
        format!("{code}://room%2Fsynthetic/{attachment}")
    );
    assert_eq!(payload["result"]["media_type"], "application/octet-stream");
    tx.rollback().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.file_observation_repairs WHERE connection_id=$1"
        )
        .bind(connection)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    let item: Uuid = sqlx::query_scalar(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash)
         VALUES(gen_random_uuid(),$1,'synthetic',repeat('0',64)) RETURNING id",
    )
    .bind(agent_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let uri = format!("{code}://demo.txt");
    let entry:Uuid = sqlx::query_scalar(
        "WITH location AS (
           INSERT INTO public.memory_urls(id,memory_node_id,url) VALUES(gen_random_uuid(),$1,$2)
           RETURNING id,url
         )
         INSERT INTO public.file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,
            uri_key,generation,descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at,memory_url_id)
         SELECT gen_random_uuid(),c.agent_id,c.id,
            encode(sha256(convert_to(jsonb_build_array(s.file_share_config,s.global_params,s.connection_schema,
              s.mcp_config,(SELECT jsonb_object_agg(param_name,param_value) FROM public.connection_params
                            WHERE connection_id=c.id))::text,'UTF8')),'hex'),
            'internal',location.url,encode(sha256(convert_to(location.url,'UTF8')),'hex'),1,$4,'','',
            true,now(),now(),location.id
         FROM public.connections c JOIN public.services s ON s.id=c.service_id CROSS JOIN location
         WHERE c.id=$3 RETURNING id"
    ).bind(item).bind(&uri).bind(connection).bind(json!({"uri":uri,"name":"demo.txt","size":5,"media_type":"text/plain"}))
        .fetch_one(&pool).await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = file_routes().with_state(AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let url = format!("http://{address}/api/file-share/items/{item}/resources?agent_id={agent_id}");
    for (token, status) in [
        (&denied, StatusCode::FORBIDDEN),
        (&outsider, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            client
                .get(&url)
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .status(),
            status
        );
    }
    let list = || async {
        let response = client.get(&url).bearer_auth(&reader).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice::<Value>(&response.bytes().await.unwrap()).unwrap()
    };
    assert_eq!(
        list().await,
        json!([{"id":entry,"name":"demo.txt","uri":uri,"media_type":"text/plain","size_bytes":5}])
    );
    let extended = client
        .get(format!("{url}&limit=501"))
        .bearer_auth(&reader)
        .send()
        .await
        .unwrap();
    assert_eq!(extended.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&extended.bytes().await.unwrap()).unwrap(),
        list().await
    );
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(list().await, json!([]));
    for operation in ["thumbnail", "content"] {
        let address = format!(
            "http://{address}/api/file-share/items/{item}/resources/{entry}/{operation}?agent_id={agent_id}"
        );
        for (token, status) in [
            (&reader, StatusCode::NOT_FOUND),
            (&denied, StatusCode::FORBIDDEN),
        ] {
            assert_eq!(
                client
                    .get(&address)
                    .bearer_auth(token)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                status
            );
        }
    }

    let path = format!("/api/file-share/browser/media/{}", Uuid::new_v4());
    let release = || client.delete(format!("http://{address}{path}"));
    assert_eq!(
        release().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let response = release().bearer_auth(&reader).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    assert!(cookie.starts_with("galaris_file_media="));
    assert!(cookie.contains("Max-Age=0"));
    assert!(cookie.contains(&format!("Path={path};")));
    server.abort();
}
