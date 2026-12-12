use super::*;
use crate::{
    app::memory::router::tests::seed_agent,
    core::{
        database,
        params::{self, crypto::Encryption},
        settings::Settings,
    },
};
use jsonwebtoken::{EncodingKey, Header, encode};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(in crate::app::memory) struct Fixture {
    pub agent: i32,
    pub peer: i32,
    pub user: i32,
    pub role: i32,
    pub pool: sqlx::PgPool,
    pub token: String,
    pub url: String,
    pub client: reqwest::Client,
    pub server: tokio::task::JoinHandle<std::io::Result<()>>,
}

pub(in crate::app::memory) async fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    fixture_with_routes(crate::app::memory::routes()).await
}

pub(in crate::app::memory) async fn fixture_with_routes(
    routes: axum::Router<AppState>,
) -> Result<Fixture, Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, user, email) = seed_agent(&mut tx).await?;
    let (peer, _, _) = seed_agent(&mut tx).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("graph-{}", Uuid::new_v4().simple()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='MEMORY_ACCESS'").bind(role).execute(&mut *tx).await?;
    tx.commit().await?;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/api/memory/graph", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move { axum::serve(listener, routes.with_state(state)).await });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    Ok(Fixture {
        agent,
        peer,
        user,
        role,
        pool,
        token,
        url,
        server,
        client,
    })
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_graph_roots_http() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let mut ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    ids.sort();
    let [first, next, last] = ids;
    let hidden = Uuid::new_v4();
    let mut tx = f.pool.begin().await?;
    let query = format!("graph{}", Uuid::new_v4().simple());
    for (item, agent) in [
        (first, f.agent),
        (next, f.agent),
        (last, f.agent),
        (hidden, f.peer),
    ] {
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,search_text)
 VALUES($1,$2,$1::uuid::text,$3,repeat('0',64),'body must stay private')").bind(item).bind(agent).bind(&query).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
 VALUES(gen_random_uuid(),$1,$2,'parent_of'),(gen_random_uuid(),$1,$3,'mentions'),(gen_random_uuid(),$4,$1,'mentions')")
 .bind(first).bind(next).bind(last).bind(hidden).execute(&mut *tx).await?;
    tx.commit().await?;
    let post = |endpoint: &str, body: Value| {
        f.client
            .post(format!("{}/{endpoint}", f.url))
            .bearer_auth(&f.token)
            .json(&body)
    };
    let read = |body| async {
        post("roots", body)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    assert_eq!(
        post("roots", json!({"agent_id":f.peer}))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    for invalid in [
        json!({"agent_id":f.agent,"limit":501}),
        json!({"agent_id":f.agent,"edge_limit":10001}),
        json!({"agent_id":f.agent,"order_by":"hierarchy","cursor":{"id":first,"activity_at":Utc::now()}}),
    ] {
        assert_eq!(
            post("roots", invalid).send().await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    post("state",json!({"agent_id":f.agent,"query":query,"expected_revision":0,"positions":{(first.to_string()):{"x":4,"y":7}}})).send().await?.error_for_status()?;
    let mut body = json!({"agent_id":f.agent,"query":query,"limit":1,"order_by":"hierarchy","defer_resource_files":true,"include_saved_positions":true});
    let one = read(body.clone()).await?;
    assert_eq!(one["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(one["nodes"][0]["id"], json!(first));
    assert_eq!(one["nodes"][0]["relation_count"], 2);
    assert_eq!(one["nodes"][0]["children_count"], 1);
    assert_eq!(one["edges"], json!([]));
    assert_eq!(one["positions"][first.to_string()], json!([4.0, 7.0]));
    assert_eq!(one["next_cursor"]["role_rank"], 3);
    assert!(!one.to_string().contains("body must stay private"));
    body["include_matching_roots"] = json!(true);
    body["edge_limit"] = json!(1);
    let matched = read(body.clone()).await?;
    assert_eq!(matched["edges"].as_array().unwrap().len(), 1);
    assert_eq!(matched["edges_truncated"], true);
    body["cursor"] = one["next_cursor"].clone();
    body["known_item_ids"] = json!([first, hidden]);
    body["include_matching_roots"] = json!(false);
    let two = read(body).await?;
    assert_eq!(two["nodes"][0]["id"], json!(next));
    assert_eq!(two["edges"][0]["source_item_id"], json!(first));
    assert_eq!(two["positions"], json!({}));
    assert!(!two.to_string().contains(&hidden.to_string()));
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(f.role)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        post("roots", json!({"agent_id":f.agent}))
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    f.server.abort();
    Ok(())
}
