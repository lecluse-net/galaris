use std::{sync::Arc, time::Duration};

use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::app::process::sharing_router::tests::{token, user};
use crate::core::{crypto::Encryption, params};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_definition_history_pages_diffs_and_revocation() {
    crate::subscribe_process_events();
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
    let share = Uuid::new_v4();
    let code = format!("history-{share}");
    let owner = user(&pool, &format!("owner-{share}"), true).await;
    let reader = user(&pool, &format!("reader-{share}"), true).await;
    let old = json!({"location":"before.bpmn", "imports":{"a":"before", "b":"removed"}});
    let new = json!({"location":"after.bpmn", "imports":{"a":"after", "c":"added"}});
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind,global_access)
            VALUES($1,'process',1) RETURNING id
         ), service AS (
            INSERT INTO public.services(code,label,description,connection_schema)
            VALUES($2,'Synthetic','','{}') RETURNING id
         ), definition AS (
            INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
                bpmn_xml,owner_user_id,share_id,share_kind,revision,global_access)
            SELECT service.id,$2,'Synthetic',$2,$4,$3,config.id,'process',3,1 FROM service,config
            RETURNING id
         )
         INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,bpmn_sources)
         SELECT gen_random_uuid(),id,v.revision,v.xml,v.sources FROM definition
         CROSS JOIN (VALUES (1,'<first/>',NULL::jsonb),(2,$5,$6),(3,$4,$7)) v(revision,xml,sources)"
    ).bind(share).bind(&code).bind(owner.0)
        .bind("<root>\n<new/>\n<extra/>\n</root>\n").bind("<root>\r\n<old/>\r\n</root>")
        .bind(&old).bind(&new).execute(&pool).await.unwrap();
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/processes/internal/definitions/{code}/history",
        listener.local_addr().unwrap()
    );
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: shutdown.clone(),
    };
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::process::routes().with_state(state))
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let bearer = token(&reader, &key);
    let get = |suffix: &str| {
        client
            .get(format!("{url}{suffix}"))
            .bearer_auth(&bearer)
            .send()
    };
    let page: Value = get("?page_size=1&exclude_current=true")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["has_more"], true);
    assert_eq!(page["items"][0]["revision"], 2);
    assert!(page["items"][0].get("content").is_none());
    let last: Value = get("?page_size=1&page=3")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(last["items"][0]["revision"], 1);
    assert_eq!(last["has_more"], false);
    assert_eq!(
        get("?page_size=500").await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        get("?page_size=501").await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(get("/4").await.unwrap().status(), StatusCode::NOT_FOUND);
    let entry: Value = get("/2")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(entry["detail"]["imports"], old["imports"]);
    assert_eq!(
        entry["diff"],
        json!({
            "revision": 2, "current_revision": 3, "additions": 2, "deletions": 1,
            "import_changes": {"added":["c"], "removed":["b"], "modified":["a"], "location_changed":true}
        })
    );
    sqlx::query("UPDATE public.share_configs SET global_access=0 WHERE id=$1")
        .bind(share)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get("").await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(get("/2").await.unwrap().status(), StatusCode::FORBIDDEN);
    super::super::definition_maintenance::verify(
        &pool,
        &client,
        &url,
        &bearer,
        &token(&owner, &key),
        share,
        reader.0,
    )
    .await;
    shutdown.cancel();
    server.await.unwrap().unwrap();
}
