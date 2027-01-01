use std::{sync::Arc, time::Duration};

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::{crypto::Encryption, params};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_sharing_preserves_live_access_and_rejects_stale_replacement() {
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
    let code = format!("process-sharing-{share}");
    let (owner, editor, stranger) = (
        user(&pool, &format!("owner-{share}"), true).await,
        user(&pool, &format!("editor-{share}"), true).await,
        user(&pool, &format!("stranger-{share}"), false).await,
    );
    sqlx::query(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES($1,'process') RETURNING id
         ), service AS (
             INSERT INTO public.services(code,label,description,connection_schema)
             VALUES($2,'Synthetic','','{}') RETURNING id
         )
         INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
                                               bpmn_xml,owner_user_id,share_id,share_kind)
         SELECT service.id,$2,'Synthetic',$2,'<fixture/>',$3,config.id,'process' FROM service,config",
    ).bind(share).bind(&code).bind(owner.0).execute(&pool).await.unwrap();

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api", listener.local_addr().unwrap());
    let url = format!("{api}/processes/internal/definitions/{code}/sharing");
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
    let owner_token = token(&owner, &key);
    let editor_token = token(&editor, &key);
    let stranger_token = token(&stranger, &key);
    crate::app::process::simulation::tests::http::verify(
        &pool, &client, &api, [&owner_token, &editor_token, &stranger_token], share,
    ).await;
    crate::app::process::engine_services::verify(
        &pool, &client, &api, &owner_token, &stranger_token,
    ).await;
    crate::app::process::definition_list::verify(
        &pool,
        &client,
        &api,
        &owner_token,
        &editor_token,
        &stranger_token,
        share,
        editor.0,
    )
    .await;
    crate::app::process::definition_detail::verify(
        &pool, &client, &api, [&owner_token, &editor_token, &stranger_token], share, editor.0,
    ).await;
    let agent = check_options(
        &pool,
        &client,
        &api,
        &owner,
        &editor,
        &owner_token,
        &editor_token,
        &stranger_token,
    )
    .await;
    crate::app::process::definition_write::verify(
        &pool, &client, &api, agent, editor.0, [&owner_token, &editor_token, &stranger_token],
    ).await;
    crate::app::process::definition_owner::verify(
        &pool, &client, &api, share, agent, editor.0, [&owner_token, &editor_token, &stranger_token],
    ).await;
    let get = |token: &str| client.get(&url).bearer_auth(token).send();
    let put = |token: &str, version: i32, grants: Value| {
        client
            .put(&url)
            .bearer_auth(token)
            .json(&json!({
                "expected_lock_version": version, "level": "private", "grants": grants,
            }))
            .send()
    };
    let owner_state = get(&owner_token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(owner_state["owner"]["id"], owner.0);
    assert_eq!(owner_state["lock_version"], 1);
    assert_eq!(owner_state["can_manage"], true);
    assert!(
        owner_state["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == editor.0 && entry["kind"] == "user")
    );
    assert_eq!(
        get(&editor_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&stranger_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    crate::app::process::collaborations::verify(
        &pool,
        &client,
        &url,
        &owner_token,
        &editor_token,
        editor.0,
        &code,
    )
    .await;
    let grant = json!([{"kind": "user", "id": editor.0, "can_write": true}]);
    let duplicates = json!([grant[0].clone(), grant[0].clone()]);
    assert_eq!(
        put(&owner_token, 1, duplicates).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        put(&owner_token, 1, json!([{"kind": "user", "id": i32::MAX}]))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let (first, second) = tokio::join!(
        put(&owner_token, 1, grant.clone()),
        put(&owner_token, 1, grant.clone())
    );
    let (first, second) = (first.unwrap().status(), second.unwrap().status());
    assert!(matches!(
        (first, second),
        (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
    ));
    let reader_state = get(&editor_token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(reader_state["lock_version"], 2);
    assert_eq!(reader_state["can_manage"], false);
    assert_eq!(reader_state["options"], json!([]));
    assert_eq!(reader_state["grants"][0]["can_write"], true);
    // Schema validation precedes ACL and version errors. An editor sees a
    // conflict for a stale version, but cannot grant access even when current.
    assert_eq!(
        put(&editor_token, 0, json!([])).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        put(&editor_token, 1, json!([])).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        put(&editor_token, 2, json!([])).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    // A migrated public definition retains its old grant as upgrade evidence.
    // Replacing live sharing must revoke it for readers and schedulers alike.
    let definition: i32 = sqlx::query_scalar(
        "WITH config AS (
             UPDATE public.share_configs SET global_access=2 WHERE id=$1 RETURNING id
         )
         UPDATE public.process_definitions SET global_access=2
         WHERE share_id=(SELECT id FROM config) RETURNING id",
    )
    .bind(share)
    .fetch_one(&pool)
    .await
    .unwrap();
    let scheduled = || async {
        let mut db = pool.acquire().await.unwrap();
        crate::app::process::scheduled_definition::options(&mut db, agent, Some(definition))
            .await
            .unwrap()
    };
    assert_eq!(scheduled().await.len(), 1);
    let read_only = put(&owner_token, 2, json!([{"kind": "user", "id": editor.0}]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(read_only["lock_version"], 3);
    assert!(scheduled().await.is_empty());
    assert_eq!(read_only["grants"][0]["can_write"], false);
    assert_eq!(get(&editor_token).await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        put(&editor_token, 2, json!([])).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let revoked = put(&owner_token, 3, json!([]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(revoked["lock_version"], 4);
    assert_eq!(revoked["grants"], json!([]));
    assert_eq!(
        put(&owner_token, 2, grant).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        get(&editor_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let revision: i32 = sqlx::query_scalar("SELECT revision FROM public.share_configs WHERE id=$1")
        .bind(share)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(revision, 4);

    shutdown.cancel();
    server.await.unwrap().unwrap();
}

async fn check_options(
    pool: &PgPool,
    client: &reqwest::Client,
    api: &str,
    owner: &User,
    editor: &User,
    owner_token: &str,
    editor_token: &str,
    stranger_token: &str,
) -> i32 {
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $1,$2,id,'Synthetic','Process' FROM title RETURNING id",
    )
    .bind(format!("options-{}", Uuid::new_v4()))
    .bind(owner.0)
    .fetch_one(pool)
    .await
    .unwrap();
    crate::app::process::external_definitions::verify(
        pool, client, api, agent, owner_token, editor_token, stranger_token,
    ).await;
    let owners = |token: &str| {
        client
            .get(format!("{api}/processes/internal/owner-options"))
            .bearer_auth(token)
            .send()
    };
    let preview = |token: &str, query: &str| {
        client
            .get(format!("{api}/processes/internal/sharing-options?{query}"))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(
        owners(stranger_token).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let choices = owners(owner_token)
        .await
        .unwrap()
        .json::<Vec<Value>>()
        .await
        .unwrap();
    assert_eq!(choices.len(), 2);
    assert_eq!(choices[0]["kind"], "user");
    assert_eq!(choices[0]["id"], owner.0);
    assert_eq!(choices[0]["is_current_user"], true);
    assert_eq!(choices[1]["kind"], "agent");
    assert_eq!(choices[1]["id"], agent);
    assert_eq!(choices[1]["is_current_user"], false);
    let query = format!("agent_id={agent}");
    for bad in [
        "",
        "agent_id=0",
        "agent_id=1&owner=team",
        "agent_id=1&owner_id=0",
    ] {
        assert_eq!(
            preview(owner_token, bad).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let state = preview(owner_token, &query)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(state["owner"]["kind"], "user");
    assert_eq!(state["owner"]["id"], owner.0);
    assert_eq!(state["level"], "private");
    assert_eq!(state["grants"], json!([]));
    let options = state["options"].as_array().unwrap();
    assert!(
        options
            .iter()
            .any(|e| e["kind"] == "user" && e["id"] == editor.0)
    );
    assert!(
        !options
            .iter()
            .any(|e| e["kind"] == "user" && e["id"] == owner.0)
    );
    let by_agent = preview(owner_token, &format!("{query}&owner=agent"))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(by_agent["owner"]["kind"], "agent");
    assert_eq!(by_agent["owner"]["id"], agent);
    let other = format!("{query}&owner_id={}", editor.0);
    assert_eq!(
        preview(owner_token, &other).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT role_id,p.id FROM unnest($1::int[]) AS role_id,public.privileges p
         WHERE p.code='PROCESS_ADMIN'",
    )
    .bind(vec![owner.1, editor.1])
    .execute(pool)
    .await
    .unwrap();
    crate::app::process::external_edits::verify(
        pool, client, api, agent, owner_token, editor_token, stranger_token,
    ).await;
    // Process administrators can select other users but still need Agent scope.
    let delegated = preview(owner_token, &other)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(delegated["owner"]["id"], editor.0);
    assert_eq!(
        preview(editor_token, &query).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "DELETE FROM public.role_privileges WHERE role_id=ANY($1)
         AND privilege_id IN (SELECT id FROM public.privileges WHERE code='PROCESS_ADMIN')",
    )
    .bind(vec![owner.1, editor.1])
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        preview(owner_token, &other).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    agent
}

pub(in crate::app::process) type User = (i32, i32, String);

pub(in crate::app::process) async fn user(pool: &PgPool, name: &str, edit: bool) -> User {
    let email = format!("process-share-{name}@example.invalid");
    let (id, role): (i32, i32) = sqlx::query_as(
        "WITH usr AS (
             INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id
         ), role AS (
             INSERT INTO public.roles(code) VALUES($2) RETURNING id
         ), assignment AS (
             INSERT INTO public.assignments(user_id,role_id,is_default)
             SELECT usr.id,role.id,true FROM usr,role
         ), grant_privilege AS (
             INSERT INTO public.role_privileges(role_id,privilege_id)
             SELECT role.id,p.id FROM role,public.privileges p WHERE $3 AND p.code='PROCESS_EDIT'
         )
         SELECT usr.id,role.id FROM usr,role",
    )
    .bind(&email)
    .bind(name)
    .bind(edit)
    .fetch_one(pool)
    .await
    .unwrap();
    (id, role, email)
}

pub(in crate::app::process) fn token((id, role, email): &User, key: &str) -> String {
    encode(
        &Header::default(),
        &json!({
            "sub": email, "user_id": id, "role_id": role, "exp": Utc::now().timestamp()+120,
        }),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}
