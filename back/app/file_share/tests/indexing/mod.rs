use reqwest::{RequestBuilder, Response};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;

pub(super) async fn index_rules(pool: &PgPool, owner: i32, connection: i32) -> events::Engine {
    let rules: Vec<_> = [
        events::OBSERVED, events::VERSION_CHANGED, events::METADATA_CHANGED, events::MOVED,
        events::DELETED, events::OBSERVATION_FAILED, events::INDEX_STALE, events::INDEX_CANCELLED,
        events::FOLDER_LISTED, events::FOLDER_RENAMED, events::FOLDER_MOVED, events::FOLDER_DELETED,
    ].into_iter().enumerate().map(|(i, event)| json!({
        "key":event, "event":event, "source":"file_index", "connection_id":connection,
        "enabled":true, "level":(["high","normal","low"][i % 3]), "actions":["refresh_dream"]
    })).collect();
    sqlx::query("INSERT INTO dream_event_rulesets(id,rules,published_by)
        SELECT coalesce(max(id),0)+1,$1,$2 FROM dream_event_rulesets")
        .bind(json!(rules)).bind(owner).execute(pool).await.unwrap();
    let engine = events::Engine::default();
    engine.refresh(pool).await.unwrap();
    engine
}

pub(super) async fn recorded(pool: &PgPool, connection: i32) -> Vec<String> {
    sqlx::query_scalar("SELECT event_type FROM dream_event_occurrences e
        JOIN dream_event_deliveries d ON d.occurrence_id=e.id
        WHERE e.connection_id=$1 ORDER BY event_type")
        .bind(connection).fetch_all(pool).await.unwrap()
}

pub(super) async fn clear_rules(pool: &PgPool, owner: i32) {
    sqlx::query("DELETE FROM dream_event_deliveries d USING dream_event_occurrences e,
        dream_event_rulesets r WHERE d.occurrence_id=e.id AND e.ruleset_id=r.id AND r.published_by=$1")
        .bind(owner).execute(pool).await.unwrap();
    sqlx::query("DELETE FROM dream_event_occurrences e USING dream_event_rulesets r
        WHERE e.ruleset_id=r.id AND r.published_by=$1").bind(owner).execute(pool).await.unwrap();
    sqlx::query("DELETE FROM dream_event_rulesets WHERE published_by=$1")
        .bind(owner).execute(pool).await.unwrap();
}
use crate::app::{
    file_share::{
        routes as file_routes,
        test_support::{agent, user},
    },
    llm::rig::provider_transport,
};

async fn send(request: RequestBuilder, expected: StatusCode) -> Response {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), expected);
    response
}

async fn read(request: RequestBuilder) -> Value {
    let response = send(request, StatusCode::OK).await;
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

// A committed marker fences earlier notices without relying on a delay.
async fn dream_wakes(pool: &PgPool, notices: &mut sqlx::postgres::PgListener) -> usize {
    let marker = Uuid::new_v4().to_string();
    sqlx::query("SELECT pg_notify('file_index_barrier',$1)")
        .bind(&marker)
        .execute(pool)
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut count = 0;
        loop {
            let notice = notices.recv().await.unwrap();
            if notice.channel() == "file_index_barrier" {
                if notice.payload() == marker {
                    return count;
                }
                continue;
            }
            let event: Value = serde_json::from_str(notice.payload()).unwrap();
            if event["name"] == "dream.wake" {
                assert!(event["room"].is_null() && event["data"].is_null());
                count += 1;
            }
        }
    })
    .await
    .unwrap()
}

async fn seed(pool: &PgPool, agent_id: i32, status: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO public.file_index_runs
         (id,agent_id,binding_stamp,runtime,root_uri,status,frontier,started_at,updated_at,
          next_attempt_at,scanned,directories,attempts,max_entries,max_depth)
         VALUES (gen_random_uuid(),$1,'synthetic','internal','synthetic://',$2::text,
                 '[{\"uri\":\"synthetic://private\"}]',now(),
                 now()-CASE WHEN $2::text='success' THEN interval '1 day' ELSE interval '0' END,
                 now(),17,2,1,100,10)
         RETURNING id",
    )
    .bind(agent_id)
    .bind(status)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_file_index_http_scopes_progress_cancellation_and_retries() {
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
    let (owner, reader) = user(&pool, &["FILE_INDEX_ACCESS"]).await;
    let (peer, operator) = user(&pool, &["FILE_INDEX_RUN"]).await;
    let (_, manager) = user(&pool, &["FILE_INDEX_RUN", "AGENT_MANAGE_ALL"]).await;
    let (_, denied) = user(&pool, &["FILE_EDIT"]).await;
    let first = agent(&pool, owner).await;
    let second = agent(&pool, peer).await;
    let running = seed(&pool, first, "running").await;
    let connection: i32 = sqlx::query_scalar(
        "WITH service AS (INSERT INTO services(code,label,description,connection_schema)
          VALUES($1,'Synthetic source','','{}') RETURNING id)
         INSERT INTO connections(service_id,agent_id,active) SELECT id,$2,true FROM service RETURNING id"
    ).bind(format!("source-{}", Uuid::new_v4().simple())).bind(first).fetch_one(&pool).await.unwrap();
    sqlx::query(concat!(include_str!("../../live_bindings.sql"),
        "UPDATE file_index_runs SET connection_id=b.connection_id,binding_stamp=b.binding_stamp
         FROM live_bindings b WHERE b.connection_id=$2 AND id=$3"))
        .bind(first).bind(connection).bind(running).execute(&pool).await.unwrap();
    let engine = index_rules(&pool, owner, connection).await;
    let finished = seed(&pool, first, "success").await;
    let foreign = seed(&pool, second, "queued").await;
    for id in [first, second] {
        sqlx::query(
            "INSERT INTO public.file_observation_repairs
             (id,agent_id,binding_stamp,runtime,started_at,payload,status,attempts,next_attempt_at,error_type)
             VALUES (gen_random_uuid(),$1,'synthetic','internal',now(),'{}','error',3,now(),'Timeout')",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = file_routes().layer(axum::Extension(engine)).with_state(AppState {
        pool: pool.clone(),
        encryption: Some(std::sync::Arc::new(
            crate::core::params::crypto::Encryption::from_master_key(
                Some("synthetic-indexing-key"),
                true,
            )
            .unwrap(),
        )),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let base = format!("http://{address}/api/file-share/indexing");
    let page = format!("{base}?agent_id={first}");
    let progress = || client.get(&page).bearer_auth(&reader);
    let cancel = |id: Uuid| client.post(format!("{base}/{id}/cancel?agent_id={first}"));
    let retry = || client.post(format!("{base}/repairs/retry?agent_id={first}"));

    send(client.get(&page), StatusCode::UNAUTHORIZED).await;
    send(
        client.get(&page).bearer_auth(&denied),
        StatusCode::FORBIDDEN,
    )
    .await;
    send(
        client.get(&page).bearer_auth(&operator),
        StatusCode::NOT_FOUND,
    )
    .await;
    for invalid in ["page=0", "page_size=0", "page_size=bad"] {
        send(
            client.get(format!("{page}&{invalid}")).bearer_auth(&reader),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    let initial = read(progress()).await;
    assert_eq!(
        read(
            client
                .get(format!("{page}&page_size=501"))
                .bearer_auth(&reader)
        )
        .await["total"],
        2
    );
    assert_eq!(initial, read(progress()).await);
    assert_eq!(initial["total"], 2);
    assert_eq!(initial["failed_repairs"], 1);
    assert_eq!(initial["runs"][0]["id"], running.to_string());
    assert_eq!(initial["runs"][0]["scanned"], 17);
    assert!(initial["runs"][0].get("frontier").is_none());
    assert!(initial["runs"][0].get("binding_stamp").is_none());
    let last = read(
        client
            .get(format!("{page}&page=2&page_size=1"))
            .bearer_auth(&reader),
    )
    .await;
    assert_eq!(last["runs"], json!([initial["runs"][1]]));
    assert_eq!(last["total"], 2);

    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
    notices.listen(crate::core::websocket::CHANNEL).await.unwrap();
    notices.listen("file_index_barrier").await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let mut runs = Runs { db: &mut tx, agent: first };
    assert!(runs.cancel(running, &mut events::Batch::new(None)).await.unwrap());
    tx.rollback().await.unwrap();
    assert_eq!(initial, read(progress()).await);
    send(cancel(running).bearer_auth(&reader), StatusCode::FORBIDDEN).await;
    send(retry().bearer_auth(&reader), StatusCode::FORBIDDEN).await;
    send(retry().bearer_auth(&operator), StatusCode::NOT_FOUND).await;
    send(cancel(foreign).bearer_auth(&manager), StatusCode::NOT_FOUND).await;
    assert_eq!(dream_wakes(&pool, &mut notices).await, 0);
    let (cancelled, repeated) = tokio::join!(
        read(cancel(running).bearer_auth(&manager)),
        read(cancel(running).bearer_auth(&manager)),
    );
    assert_eq!(cancelled, json!({"cancelled": true}));
    assert_eq!(repeated, cancelled);
    assert_eq!(read(cancel(finished).bearer_auth(&manager)).await, cancelled);
    let cancelled = read(progress()).await;
    assert_eq!(cancelled["runs"][0]["status"], "cancelled");
    assert_eq!(cancelled["runs"][1], initial["runs"][1]);
    read(cancel(running).bearer_auth(&manager)).await;
    assert_eq!(cancelled, read(progress()).await);
    assert_eq!(recorded(&pool, connection).await, [events::INDEX_CANCELLED]);
    assert_eq!(dream_wakes(&pool, &mut notices).await, 1);
    clear_rules(&pool, owner).await;

    let (one, two) = tokio::join!(
        read(retry().bearer_auth(&manager)),
        read(retry().bearer_auth(&manager))
    );
    let mut counts = [
        one["retried"].as_u64().unwrap(),
        two["retried"].as_u64().unwrap(),
    ];
    counts.sort();
    assert_eq!(counts, [0, 1]);
    let reopened = read(progress()).await;
    assert_eq!(reopened["pending_repairs"], 1);
    assert_eq!(reopened["failed_repairs"], 0);
    let other = read(
        client
            .get(format!("{base}?agent_id={second}"))
            .bearer_auth(&operator),
    )
    .await;
    assert_eq!(other["failed_repairs"], 1);
    assert_eq!(other["runs"][0]["status"], "queued");
    let service = format!("cloud-{}", Uuid::new_v4().simple());
    let connection:i32=sqlx::query_scalar(
        "WITH service AS (
             INSERT INTO public.services(code,label,description,connection_schema,file_share_config)
             VALUES($1,'Synthetic file indexing','',$2,$3) RETURNING id
         ) INSERT INTO public.connections(agent_id,service_id,active)
           SELECT $4,id,true FROM service RETURNING id"
    ).bind(&service)
        .bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password"}}}))
        .bind(json!({"service":"nextcloud","base_url":"https://synthetic.invalid","param_map":{"login":"login","password":"password"}}))
        .bind(first).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES($1,'login','synthetic'),($1,'password','synthetic'),($1,'services.fileindexing','recursive')")
        .bind(connection).execute(&pool).await.unwrap();
    let start = |token: &str| {
        client.post(&base).bearer_auth(token).header("content-type","application/json")
        .body(json!({"agent_id":first,"root_uri":format!("{service}://Archive space/"),"max_depth":3}).to_string())
    };
    send(start(&reader), StatusCode::FORBIDDEN).await;
    send(start(&operator), StatusCode::NOT_FOUND).await;
    let (a, b) = tokio::join!(read(start(&manager)), read(start(&manager)));
    assert_eq!(a, b);
    assert_eq!(dream_wakes(&pool, &mut notices).await, 1);
    assert_eq!(a["root_uri"], format!("{service}://Archive%20space/"));
    assert_eq!(a["status"], "queued");
    assert_eq!(a["max_depth"], 3);
    assert!(a.get("frontier").is_none());
    assert_eq!(read(progress()).await["total"], 3);
    let id: Uuid = a["id"].as_str().unwrap().parse().unwrap();
    let frontier: Value =
        sqlx::query_scalar("SELECT frontier FROM public.file_index_runs WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        frontier,
        json!([{"uri":a["root_uri"],"cursor":null,"depth":0}])
    );
    read(cancel(id).bearer_auth(&manager)).await;
    assert_ne!(read(start(&manager)).await["id"], a["id"]);
    assert_eq!(dream_wakes(&pool, &mut notices).await, 2);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    send(start(&manager), StatusCode::FORBIDDEN).await;
    assert_eq!(dream_wakes(&pool, &mut notices).await, 0);
    server.abort();
}
