use super::*;
use crate::core::params::{self, crypto::Encryption};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::{
    net::TcpListener,
    sync::Notify,
    time::{Duration, timeout},
};
use uuid::Uuid;

#[derive(Default)]
struct Provider {
    pause: AtomicBool,
    arrived: Notify,
    resume: Notify,
}

async fn mcp(State(provider): State<Arc<Provider>>, Json(call): Json<Value>) -> Response {
    let result = match call["method"].as_str().unwrap() {
        "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" => {
            if provider.pause.swap(false, Ordering::SeqCst) {
                provider.arrived.notify_one();
                provider.resume.notified().await;
            }
            json!({"tools":[
                {"name":"lookup","description":"Synthetic remote lookup"},
                {"name":"reflected","description":"synthetic-private-value"}
            ]})
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    Json(json!({"jsonrpc":"2.0","id":call["id"],"result":result})).into_response()
}

fn find<'a>(group: &'a Value, name: &str) -> Option<&'a Value> {
    group["mcp_tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_and_connections_http_mcp_catalog_isolates_accounts_and_rechecks_after_discovery()
 {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let key = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let signature = params::auth_key(&pool, &key).await.unwrap();
    let marker = format!("inventory-{}", Uuid::new_v4().simple());
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(&marker)
        .fetch_one(&pool)
        .await
        .unwrap();
    let grant = |code: &'static str| {
        sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code=$2")
        .bind(role).bind(code).execute(&pool)
    };
    grant("SERVICE_ACCESS").await.unwrap();
    let mut users = Vec::new();
    let mut tokens = Vec::new();
    for suffix in ["owner", "other"] {
        let email = format!("{marker}-{suffix}@example.invalid");
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id",
        )
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)",
        )
        .bind(id)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
        users.push(id);
        tokens.push(
            encode(
                &Header::default(),
                &json!({"sub":email,"user_id":id,"role_id":role,"exp":Utc::now().timestamp()+120}),
                &EncodingKey::from_secret(signature.as_bytes()).expect("valid test signing key"),
            )
            .unwrap(),
        );
    }
    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES($1,'N') RETURNING id")
            .bind(&marker)
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
        VALUES($1,$2,$3,'Synthetic','Inventory') RETURNING id",
    )
    .bind(users[0])
    .bind(title)
    .bind(&marker)
    .fetch_one(&pool)
    .await
    .unwrap();

    let provider = Arc::new(Provider::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let remote = Router::new()
        .route("/mcp", post(mcp))
        .with_state(provider.clone());
    let server = tokio::spawn(async move { axum::serve(listener, remote).await.unwrap() });
    let service:i32=sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema,mail_config,mcp_config)
         VALUES($1,'Synthetic mail','Two mailboxes',$2,$3,$4) RETURNING id")
        .bind(&marker)
        .bind(json!({"params":{"email":{"type":"string"},"password":{"type":"password"}}}))
        .bind(json!({"settings":{"imap_host":"imap.example.invalid","smtp_host":"smtp.example.invalid"},
            "param_map":{"email_address":"email","imap_username":"email","smtp_username":"email",
                "imap_password":"password","smtp_password":"password","allowed_mailboxes":"","approver_user_id":""}}))
        .bind(json!({"type":"http","url":endpoint,"headers":{"X-Marker":"synthetic-private-value"}}))
        .fetch_one(&pool).await.unwrap();
    let mut ids = Vec::new();
    for index in 0..2 {
        let account: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active,singleton_key)
             VALUES($1,$2,true,NULL) RETURNING id",
        )
        .bind(agent)
        .bind(service)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'email',$2)")
            .bind(account).bind(format!("box-{index}@example.invalid")).execute(&pool).await.unwrap();
        ids.push(account);
    }
    sqlx::query(
        "INSERT INTO public.service_function_state(service_id,function_name,enabled)
        VALUES($1,'mail_search',false)",
    )
    .bind(service)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'mail_search',true,'ask'),($1,'lookup',false,'disabled')",
    )
    .bind(ids[1])
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('process','Processes','','{}') ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let process: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='process' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/services/agents/{agent}/mcp-tools",
        listener.local_addr().unwrap()
    );
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key),
        secure_cookies: false,
        shutdown: Default::default(),
    };
    let api = crate::app::services::coexist_routes().with_state(state);
    let web = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = |viewer: usize| client.get(&url).bearer_auth(&tokens[viewer]).send();
    assert_eq!(request(1).await.unwrap().status(), 403);
    let catalog: Vec<Value> = request(0)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let accounts = catalog
        .iter()
        .filter(|group| group["service_id"] == service)
        .collect::<Vec<_>>();
    assert_eq!(accounts.len(), 2);
    for (index, group) in accounts.iter().enumerate() {
        assert_eq!(group["connection_id"], ids[index]);
        assert_eq!(
            group["mail_address"],
            format!("box-{index}@example.invalid")
        );
        assert_eq!(group["source"], "mixed");
        assert_eq!(group["error"], "");
        assert_eq!(find(group, "mail_search").unwrap()["enabled"], index == 1);
        assert_eq!(find(group, "lookup").unwrap()["enabled"], index == 0);
        assert!(find(group, "reflected").is_none());
    }
    let engines = |rows: &[Value]| {
        rows.iter()
            .find(|g| g["connection_id"] == process)
            .and_then(|g| find(g, "process_admin_engines"))
            .map(|d| d["enabled"].clone())
    };
    assert_eq!(engines(&catalog), None);
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES($1,'services.management_scope','all')",
    )
    .bind(process)
    .execute(&pool)
    .await
    .unwrap();
    grant("AGENT_MANAGE_ALL").await.unwrap();
    let updated: Vec<Value> = request(1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(engines(&updated), Some(json!(true)));

    provider.pause.store(true, Ordering::SeqCst);
    let delayed = tokio::spawn(request(1));
    timeout(Duration::from_secs(5), provider.arrived.notified())
        .await
        .unwrap();
    sqlx::query(
        "DELETE FROM public.role_privileges r USING public.privileges p
       WHERE r.role_id=$1 AND r.privilege_id=p.id AND p.code='AGENT_MANAGE_ALL'",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    provider.resume.notify_one();
    assert_eq!(delayed.await.unwrap().unwrap().status(), 403);

    server.abort();
    let _ = server.await;
    let unavailable: Vec<Value> = client
        .get(&url)
        .bearer_auth(&tokens[0])
        .header("Accept-Language", "fr")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let mailbox = unavailable
        .iter()
        .find(|row| row["connection_id"] == ids[1])
        .unwrap();
    assert_eq!(
        mailbox["error"],
        "Le serveur MCP externe n’a pas pu être inspecté."
    );
    assert!(find(mailbox, "lookup").is_none());
    assert_eq!(find(mailbox, "mail_search").unwrap()["enabled"], true);

    sqlx::query("UPDATE public.connections SET active=false WHERE agent_id=$1 AND service_id=$2")
        .bind(agent)
        .bind(service)
        .execute(&pool)
        .await
        .unwrap();
    let dormant: Vec<Value> = request(0)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = dormant
        .iter()
        .filter(|g| g["service_id"] == service)
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["connection_id"].is_null());
    assert_eq!(rows[0]["mail_address"], "");
    assert_eq!(find(rows[0], "mail_search").unwrap()["enabled"], false);
    assert!(find(rows[0], "lookup").is_none());
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(request(0).await.unwrap().status(), 403);
    web.abort();
    for (table, column, id) in [
        ("connections", "agent_id", agent),
        ("agents", "id", agent),
        ("titles", "id", title),
        ("services", "id", service),
        ("assignments", "role_id", role),
        ("role_privileges", "role_id", role),
        ("roles", "id", role),
        ("users", "id", users[0]),
        ("users", "id", users[1]),
    ] {
        sqlx::query(&format!("DELETE FROM public.{table} WHERE {column}=$1"))
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
}
