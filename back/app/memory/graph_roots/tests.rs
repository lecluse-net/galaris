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
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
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
    crate::core::tls::install_default();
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
    for values in [
        json!({"agent_id":f.agent,"limit":501,"edge_limit":10001}),
        json!({"agent_id":f.agent,"geometry_limit":4000}),
        json!({"agent_id":f.agent,"geometry_3d":true,"geometry_limit":4001,"query":"a".repeat(4001)}),
        json!({"agent_id":f.agent,"include_saved_positions":true,"query":"z".repeat(2001)}),
    ] {
        read(values).await?;
    }
    for invalid in [
        json!({"agent_id":f.agent,"limit":0}),
        json!({"agent_id":f.agent,"edge_limit":0}),
        json!({"agent_id":f.agent,"geometry_3d":true,"geometry_limit":0}),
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
    // The preview and first full page do not request links to later pages.
    // Expanding the page must keep the preview's anchor and add local links.
    let geometry = json!({"agent_id":f.agent,"query":query,"geometry_3d":true,
        "order_by":"hierarchy","defer_resource_files":true,"include_matching_roots":true,"limit":2});
    let mut local = geometry.clone();
    local["include_matching_roots"] = json!(false);
    local["limit"] = json!(1);
    let (a, b) = tokio::join!(read(local.clone()), read(local.clone()));
    let preview = a?;
    assert_eq!(preview, b?);
    assert_eq!(preview["links"], json!([]));
    assert_eq!(preview["has_more"], true);
    // Both links fit the large window. With only one link allowed, the
    // original cursor and positions must survive the smaller retry.
    let mut wide = local.clone();
    wide["geometry_limit"] = json!(4000);
    wide["edge_limit"] = json!(1);
    assert_eq!(read(wide.clone()).await?, preview);
    wide["edge_limit"] = json!(2);
    let complete = read(wide).await?;
    assert_eq!(complete["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(complete["links"].as_array().unwrap().len(), 2);
    assert_eq!(complete["has_more"], false);
    assert_eq!(complete["xyz"][0], preview["xyz"][0]);
    local["limit"] = json!(2);
    let first_page = read(local).await?;
    assert_eq!(first_page["xyz"][0], preview["xyz"][0]);
    assert_eq!(first_page["links"].as_array().unwrap().len(), 1);
    assert!(!first_page.to_string().contains(&hidden.to_string()));
    assert_eq!(first_page["xyz"][0][0], 4.0);
    assert_eq!(first_page["xyz"][0][1], 7.0);
    let z = first_page["xyz"][0][2].as_f64().unwrap();
    assert!(first_page["xyz"][1][2].as_f64().unwrap() < z);
    assert!(
        first_page["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e[1] == 0 && e[2] == 1 && e[3] == "parent_of")
    );
    let mut next_page = geometry.clone();
    next_page["cursor"] = first_page["next_cursor"].clone();
    let remaining = read(next_page).await?;
    assert_eq!(remaining["nodes"][0]["id"], json!(last));
    assert_eq!(remaining["links"][0][1], json!(first));
    assert_eq!(remaining["links"][0][2], 0);
    assert_eq!(remaining["links"][0][3], "mentions");
    assert_eq!(read(geometry.clone()).await?["xyz"], first_page["xyz"]);
    let stored: Vec<(Uuid, f64, i32)> = sqlx::query_as(
        "SELECT node_key,z,layout_version FROM public.memory_graph_positions p
         JOIN public.memory_graph_views v ON v.id=p.view_id WHERE v.agent_id=$1 AND v.user_id=$2",
    )
    .bind(f.agent)
    .bind(f.user)
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(stored.len(), 3);
    assert!(stored.contains(&(first, z, super::geometry::VERSION)));
    assert_eq!(
        read(json!({"agent_id":f.agent,"geometry_3d":true,"query":"unmatchedsynthetic"})).await?["xyz"],
        json!([])
    );
    // Neither a cached position nor an unmanaged item bypasses a new source
    // requirement. Check both the on-page item and a cross-page link.
    sqlx::query(
        "UPDATE public.memory_items SET metadata=jsonb_build_object('evidence_validator','conversation')
         WHERE id=$1",
    )
    .bind(next)
    .execute(&f.pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,metadata)
         VALUES(gen_random_uuid(),$1,'synthetic','synthetic:unverified',
                jsonb_build_object('evidence_validator','conversation'))",
    )
    .bind(last)
    .execute(&f.pool)
    .await?;
    let restricted = read(geometry.clone()).await?;
    assert_eq!(restricted["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(restricted["nodes"][0]["id"], json!(first));
    assert_eq!(restricted["xyz"], json!([first_page["xyz"][0]]));
    assert_eq!(restricted["links"], json!([]));
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(f.role)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        post("roots", geometry).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    f.server.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_graph_offline_batches() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let query = format!("offline{}", Uuid::new_v4().simple());
    // Only the memory projection exists. No service, connection, catalogue or
    // file is available to answer a resource request.
    let mut tx = f.pool.begin().await?;
    let directory: Uuid = sqlx::query_scalar(
        "WITH projected AS (
            INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,node_kind,
                source_managed,managed_source_kind,managed_source_ref,deletion_protected,primary_url)
            SELECT key,$1,key::text,$2,repeat('0',64),CASE WHEN i=0 THEN 'directory' ELSE 'file' END,
                true,'file_catalogue',key::text,true,
                CASE WHEN i=0 THEN 'offline://' ELSE 'offline://private-path/'||i END
            FROM (SELECT i,gen_random_uuid() AS key FROM generate_series(0,501) i) batch
            RETURNING id,node_kind,primary_url
        ), locations AS (
            INSERT INTO public.memory_urls(id,memory_node_id,url)
            SELECT gen_random_uuid(),id,primary_url FROM projected
        ), links AS (
            INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
            SELECT gen_random_uuid(),root.id,child.id,'parent_of' FROM projected root,projected child
            WHERE root.node_kind='directory' AND child.node_kind='file'
        ) SELECT id FROM projected WHERE node_kind='directory'",
    )
    .bind(f.agent)
    .bind(&query)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let post = |endpoint: &str, body: Value| {
        f.client.post(format!("{}/{endpoint}", f.url)).bearer_auth(&f.token).json(&body).send()
    };
    let roots: Value = post("roots", json!({"agent_id":f.agent,"query":query,
        "defer_resource_files":true,"geometry_3d":true})).await?.error_for_status()?.json().await?;
    assert_eq!(roots["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(roots["nodes"][0]["id"], json!(directory));
    assert_eq!(roots["nodes"][0]["children_count"], 501);
    assert_eq!(roots["nodes"][0]["resource_root"], true);
    let mut body = json!({"agent_id":f.agent,"query":query,"item_id":directory,
        "limit":500,"children_only":true});
    let legacy: Value = post("expand", body.clone()).await?.error_for_status()?.json().await?;
    body["geometry_3d"] = json!(true);
    let first: Value = post("expand", body.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(first["nodes"].as_array().unwrap().len(), 501);
    assert_eq!(first["links"].as_array().unwrap().len(), 500);
    assert_eq!(first["xyz"][0], roots["xyz"][0]);
    assert!(!first.to_string().contains("private-path"));
    assert!(first["nodes"][1].get("created_at").is_none());
    assert!(first.to_string().len() < legacy.to_string().len());
    body["cursor"] = first["next_cursor"].clone();
    let last: Value = post("expand", body).await?.error_for_status()?.json().await?;
    assert_eq!(last["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(last["has_more"], false);
    assert!(first["nodes"].as_array().unwrap().iter().all(|n| n["id"] != last["nodes"][1]["id"]));
    let branches = json!({(directory.to_string()):1});
    post("state", json!({"agent_id":f.agent,"query":query,"expected_revision":0,
        "preferences":{"resource_branches":branches}})).await?.error_for_status()?;
    let restored: Value = post("state/read", json!({"agent_id":f.agent,"query":query}))
        .await?.error_for_status()?.json().await?;
    assert_eq!(restored["preferences"]["resource_branches"], branches);
    f.server.abort();
    Ok(())
}
