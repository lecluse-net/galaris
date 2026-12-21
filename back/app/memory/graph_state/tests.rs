use std::sync::Arc;

use super::*;
use crate::{
    app::memory::router::tests::seed_agent,
    core::{
        database,
        params::{self, crypto::Encryption},
        settings::Settings,
    },
};
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_graph_state_http() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (peer, other, other_email) = seed_agent(&mut tx).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("layout-{}", Uuid::new_v4().simple()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$3,true),($2,$3,true)")
        .bind(owner).bind(other).bind(role).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code='MEMORY_ACCESS'",
    )
    .bind(role)
    .execute(&mut *tx)
    .await?;
    let item = Uuid::new_v4();
    let hidden = Uuid::new_v4();
    for (id, scope) in [(item, agent), (hidden, peer)] {
        sqlx::query(
            "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash)
                     VALUES($1,$2,$1::uuid::text,'Sample note',repeat('0',64))",
        )
        .bind(id)
        .bind(scope)
        .execute(&mut *tx)
        .await?;
    }
    let node: Uuid = sqlx::query_scalar(
        "WITH n AS (
             INSERT INTO public.memory_context_nodes(id,owner_agent_id,context_kind,context_key,title)
             VALUES(gen_random_uuid(),$1,'conversation','fixture','Fixture') RETURNING id
         ) INSERT INTO public.memory_context_edges(id,context_node_id,item_id)
           SELECT gen_random_uuid(),id,$2 FROM n RETURNING context_node_id",
    ).bind(agent).bind(item).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let bearer = |email: &str, user_id: i32| {
        encode(
            &Header::default(),
            &json!({"sub":email,"user_id":user_id,"role_id":role,"exp":Utc::now().timestamp()+120}),
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
        )
    };
    let token = bearer(&email, owner)?;
    let stranger = bearer(&other_email, other)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/api/memory/graph/state", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            crate::app::memory::coexist_routes().with_state(state),
        )
        .await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let read = |auth: &str| {
        client
            .post(format!("{url}/read"))
            .bearer_auth(auth)
            .json(&json!({"agent_id":agent}))
    };
    let save = |body: Value| client.post(&url).bearer_auth(&token).json(&body);
    assert_eq!(
        read(&stranger).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        save(json!({"agent_id":agent,"expected_revision":0,"preferences":{"camera":{"zoom":0}}}))
            .send()
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let initial = json!({"agent_id":agent,"expected_revision":0,
        "positions":{(item.to_string()):{"x":1,"y":2},(hidden.to_string()):{"x":3,"y":4}},
        "preferences":{"expanded_branches":[node,hidden],"resource_branches":{(item.to_string()):3},
            "camera_3d":{"position":[1,2,3],"target":[0,0,0]}}});
    let (a, b) = tokio::join!(save(initial.clone()).send(), save(initial).send());
    let (a, b) = (a?, b?);
    let (success, stale) = if a.status().is_success() {
        (a, b)
    } else {
        (b, a)
    };
    let saved: Value = success.error_for_status()?.json().await?;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(saved["revision"], 1);
    assert_eq!(
        saved["positions"],
        json!({(item.to_string()):{"x":1.0,"y":2.0}})
    );
    assert_eq!(saved["preferences"]["expanded_branches"], json!([node]));
    assert_eq!(saved["preferences"]["camera_3d"]["layout_version"], 1);
    let id: Uuid = sqlx::query_scalar(
        "SELECT id FROM public.memory_graph_views WHERE user_id=$1 AND agent_id=$2
        AND context_key='a56166c334e737984d3cc93b11ac54c25cf1e5fe2b115f22a8b82e6c5b29ec8b'",
    )
    .bind(owner)
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    let saved: Value = save(json!({"agent_id":agent,"expected_revision":1,
        "positions":{(item.to_string()):{"x":9,"y":9}},"preferences":{"camera_3d":null}}))
    .send()
    .await?
    .error_for_status()?
    .json()
    .await?;
    assert_eq!(saved["positions"][item.to_string()]["x"], 1.0);
    assert!(saved["preferences"]["camera_3d"].is_null());
    assert_eq!(
        saved["preferences"]["resource_branches"][item.to_string()],
        3
    );
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(item)
        .execute(&pool)
        .await?;
    let reopened: Value = read(&token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(reopened["preferences"]["expanded_branches"], json!([]));
    assert_eq!(reopened["preferences"]["resource_branches"], json!({}));
    assert_eq!(reopened["positions"], json!({}));
    sqlx::query("UPDATE public.memory_graph_positions SET x='NaN' WHERE view_id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    for _ in 0..2 {
        let repaired: Value = read(&token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(repaired["revision"], 3);
    }
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await?;
    assert_eq!(read(&token).send().await?.status(), StatusCode::FORBIDDEN);
    server.abort();
    Ok(())
}
