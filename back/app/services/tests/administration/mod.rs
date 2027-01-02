mod deletion;
use std::sync::Arc;

use chrono::{TimeDelta, Utc};
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::{services::providers::calendar, connection, services},
    core::{
        http::AppState,
        crypto::Encryption, params,
    },
};

async fn principal(pool: &PgPool, role: i32) -> (i32, i32, String) {
    let marker = Uuid::new_v4().simple().to_string();
    let email = format!("administration-{marker}@example.invalid");
    let user:i32=sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id")
       .bind(&email).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let agent:i32=sqlx::query_scalar("WITH title AS (INSERT INTO public.titles(label,gender) VALUES($2,'N') RETURNING id)
       INSERT INTO public.agents(user_id,title_id,code,first_name,last_name) SELECT $1,id,$2,'Synthetic','Administrator' FROM title RETURNING id")
       .bind(user).bind(marker).fetch_one(pool).await.unwrap();
    (user, agent, email)
}

fn token(role: i32, user: i32, email: &str, key: &str) -> String {
    encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap()
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_and_connections_http_preserves_settings_and_authority() {
    crate::subscribe_scheduled_events();
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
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
    let key = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let signature = params::auth_key(&pool, &key).await.unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("service-admin-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('SERVICE_EDIT','CONNECTION_EDIT','CALENDAR_ACCESS','CALENDAR_EDIT')")
        .bind(role).execute(&pool).await.unwrap();
    let (owner, agent, email) = principal(&pool, role).await;
    let (other, other_agent, other_email) = principal(&pool, role).await;
    let owner_token = token(role, owner, &email, &signature);
    let other_token = token(role, other, &other_email, &signature);
    let code = format!("synthetic-calendar-{}", Uuid::new_v4().simple());
    let cancel = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key),
        secure_cookies: false,
        shutdown: cancel.clone(),
    };
    let service_api = services::routes()
        .merge(connection::routes())
        .merge(calendar::routes())
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let stop = cancel.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, service_api)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let call = |method: Method, path: String, access: &str| {
        client
            .request(method, format!("{host}{path}"))
            .bearer_auth(access)
    };
    let work: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,singleton_key,active)
         SELECT id,$1,0,true FROM public.services WHERE code='work' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let work_scope = || {
        call(
            Method::PUT,
            format!("/api/connections/{work}/management-scope"),
            &owner_token,
        )
        .json(&json!({"value":"team"}))
    };
    let work_delegation = |value: Option<&str>| {
        call(
            Method::PUT,
            format!("/api/connections/{work}/work-delegation-scope"),
            &owner_token,
        )
        .json(&json!({"value":value}))
    };
    assert_eq!(
        work_scope().send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        work_delegation(Some("all")).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code IN ('AGENT_MANAGE_ALL','PERMISSION_DECIDE','PERMISSION_REVOKE')")
        .bind(role).execute(&pool).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            work_scope().send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(
        work_delegation(Some("personal"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        work_delegation(Some("none")).send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let contact: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,singleton_key,active)
         SELECT id,$1,0,true FROM public.services WHERE code='contact' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        call(
            Method::PUT,
            format!("/api/connections/{contact}/work-delegation-scope"),
            &owner_token
        )
        .json(&json!({"value":"all"}))
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let choices: Value = call(
        Method::GET,
        "/api/connections/service-options".into(),
        &owner_token,
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    let work_schema = &choices
        .as_array()
        .unwrap()
        .iter()
        .find(|service| service["code"] == "work")
        .expect("Work Service")["connection_schema"]["params"];
    assert_eq!(
        work_schema["services.management_scope"]["default"],
        "personal"
    );
    assert_eq!(
        work_schema["services.work_delegation_scope"]["default"],
        "team"
    );
    let params: Value = call(
        Method::GET,
        format!("/api/connections/{work}/params"),
        &owner_token,
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(params["params"]["services.management_scope"], "team");
    assert_eq!(
        params["params"]["services.work_delegation_scope"],
        "personal"
    );
    assert_eq!(
        work_delegation(Some("all")).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    // Both an explicit default and the reset inherit the same team scope.
    for value in [Some("all"), None, None, Some("team"), None] {
        assert_eq!(
            work_delegation(value).send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
    }
    let reset: Value = call(
        Method::GET,
        format!("/api/connections/{work}/params"),
        &owner_token,
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(reset["params"]["services.management_scope"], "team");
    assert_eq!(
        reset["params"]["services.work_delegation_scope"],
        Value::Null
    );
    let functions: Value = call(
        Method::GET,
        format!("/api/connections/{work}/functions"),
        &owner_token,
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    let work_run = functions["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|function| function["name"] == "work_run")
        .expect("Work policy in the native API");
    assert_eq!(work_run["default_state"], "enabled");
    assert_eq!(work_run["effective_state"], "enabled");
    assert_eq!(work_run["state_source"], "native_default");
    let override_policy: Value = call(
        Method::PUT,
        format!("/api/connections/{work}/capabilities"),
        &owner_token,
    )
    .json(&json!({"function_name":"work_run","capability_kind":"tool","state":"ask"}))
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(override_policy["default_state"], "enabled");
    assert_eq!(override_policy["effective_state"], "ask");
    let permissions = format!("/api/services/agents/{agent}/permissions?connection_id={work}");
    let dashboard: Value = call(Method::GET, permissions.clone(), &owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dashboard["connections"].as_array().unwrap().len(), 1);
    assert_eq!(
        dashboard["connections"][0]["management_scope"]["value"],
        "team"
    );
    let decision = dashboard["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "work_run")
        .unwrap();
    assert_eq!(decision["effective_state"], "ask");
    assert_eq!(decision["policy_source"], "connection");
    // Repeating a local choice and changing one override to another
    // preserve inheritance. Returning to the Service changes it once.
    for (state, global, inherit, expected) in [
        ("ask", false, false, "ask"),
        ("disabled", false, false, "disabled"),
        ("default", true, false, "disabled"),
        ("default", true, true, "default"),
        ("default", true, true, "default"),
        ("default", false, false, "default"),
    ] {
        let saved: Value = call(
            Method::PUT,
            format!("/api/connections/{work}/capabilities"),
            &owner_token,
        )
        .json(&json!({"function_name":"work_run","state":state,
                      "global_policy":global,"inherit_connection":inherit}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(saved["connection_state"], expected);
    }
    let chat: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,singleton_key,active)
         SELECT id,$1,0,true FROM public.services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    for (connection, enabled, expected) in [
        (work, true, StatusCode::UNPROCESSABLE_ENTITY),
        (chat, false, StatusCode::NO_CONTENT),
        (chat, true, StatusCode::NO_CONTENT),
        (chat, true, StatusCode::NO_CONTENT),
        (chat, false, StatusCode::NO_CONTENT),
        (chat, false, StatusCode::NO_CONTENT),
    ] {
        let response = call(
            Method::PUT,
            format!("/api/connections/{connection}/voice-auto-answer"),
            &owner_token,
        )
        .json(&json!({"enabled":enabled}))
        .send().await.unwrap();
        assert_eq!(response.status(), expected);
    }
    sqlx::query("DELETE FROM public.role_privileges r USING public.privileges p
                 WHERE r.role_id=$1 AND r.privilege_id=p.id AND p.code IN ('AGENT_MANAGE_ALL','PERMISSION_DECIDE','PERMISSION_REVOKE')")
        .bind(role).execute(&pool).await.unwrap();
    assert_eq!(
        call(Method::GET, permissions, &owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let response = call(Method::POST, "/api/services".into(), &owner_token)
        .json(&json!({
            "code":code, "label":"Synthetic calendar", "description":"",
            "work_config":{"objective":"<p>Schedule an appointment.</p>"},
            "connection_schema":{"params":{"url":{"type":"password"},"label":{"type":"string"}}},
            "calendar_config":{"settings":{"source_kind":"ical"},"param_map":{"url":"url","label":"label"}}
        }))
        .send().await.unwrap();
    let status = response.status();
    let definition: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{definition}");
    assert_eq!(
        definition["work_config"]["objective"],
        "<p>Schedule an appointment.</p>"
    );
    let service = definition["id"].as_i64().unwrap();
    let conversation = format!("/api/services/{service}/conversation-tools");
    let change = json!({"source":"native","name":"calendar_events","enabled":true});
    let saved = call(Method::PATCH, conversation.clone(), &owner_token)
        .json(&change)
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let reopened: Value = call(Method::GET, conversation.clone(), &owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        reopened["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "calendar_events" && tool["enabled"] == true)
    );
    let rejected = call(Method::PATCH, conversation, &owner_token)
        .json(&json!({"source":"external","name":"calendar_events","enabled":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let before = crate::app::services::management_read::connection_options(&pool, false).await.unwrap();
    let before = serde_json::to_value(before).unwrap();
    assert_ne!(before.as_array().unwrap().iter()
        .find(|row| row["id"] == service).unwrap()["description"], "Updated synthetic calendar");
    let updated = call(
        Method::PUT,
        format!("/api/services/{service}"),
        &owner_token,
    )
    .json(&json!({
        "description":"Updated synthetic calendar",
        "work_config":{"objective":"<p>Confirm the appointment.</p>"}
    }))
    .send()
    .await
    .unwrap();
    let status = updated.status();
    let updated: Value = updated.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["description"], "Updated synthetic calendar");
    assert_eq!(
        updated["work_config"]["objective"],
        "<p>Confirm the appointment.</p>"
    );
    let response = call(
        Method::PUT,
        format!("/api/services/{service}/global-params"),
        &owner_token,
    )
    .json(&json!({"params":{
       "label":{"value":"Imposed name","forced":true},
       "url":{"value":"https://calendar.example.invalid/secret-ics-path"}
    }}))
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let params: Value = response.json().await.unwrap();
    assert_eq!(
        params["params"]["url"],
        json!({"value":null,"configured":true,"secret":true,"forced":false})
    );
    let index = call(Method::GET, "/api/services".into(), &owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!index.contains("secret-ics-path"));
    // The same viewer can lose Service access while retaining Connections.
    // Reopening, including as another manager, must never reuse global values.
    let options = |token: &str| call(Method::GET, "/api/connections/service-options".into(), token);
    let privilege: i32 = sqlx::query_scalar(
        "DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id=(
            SELECT id FROM public.privileges WHERE code='SERVICE_EDIT'
         ) RETURNING privilege_id",
    )
    .bind(role)
    .fetch_one(&pool)
    .await
    .unwrap();
    for token in [&owner_token, &other_token] {
        let rows: Vec<Value> = options(token).send().await.unwrap()
            .error_for_status().unwrap().json().await.unwrap();
        let item = rows.iter().find(|row| row["id"] == service).unwrap();
        assert_eq!(item["description"], "Updated synthetic calendar");
        assert_eq!(item["global_params"], json!({}));
        assert!(!item.to_string().contains("secret-ics-path"));
        assert!(!item.to_string().contains("Imposed name"));
    }
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) VALUES($1,$2)")
        .bind(role)
        .bind(privilege)
        .execute(&pool)
        .await
        .unwrap();
    let rows: Vec<Value> = options(&owner_token).send().await.unwrap()
        .error_for_status().unwrap().json().await.unwrap();
    let item = rows.iter().find(|row| row["id"] == service).unwrap();
    assert_eq!(item["global_params"]["label"]["value"], "Imposed name");
    assert_eq!(item["global_params"]["url"], params["params"]["url"]);
    assert!(!item.to_string().contains("secret-ics-path"));
    // Import, overwrite and export the same binding without copying its credentials.
    let bridge = format!("bridge-{}", Uuid::new_v4().simple());
    let definition = json!({
        "code":bridge, "label":"Synthetic gateway",
        "connection_schema":{"params":{"access_token":{"type":"password"},"phone_number_id":{"type":"string"},
            "obsolete":{"type":"password"}}},
        "mcp_config":{"type":"http","url":"https://synthetic.invalid/mcp",
            "auth":{"type":"bearer","param":"obsolete"}},
        "messenger_config":{"service":"whatsapp","settings":{"verify_token":"synthetic-private-value",
            "app_secret":"synthetic-signing-value"},"param_map":{"access_token":"access_token","phone_number_id":"phone_number_id"}},
        "file_share_config":{"service":option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture"),"base_url":"https://synthetic.invalid/files"}
    });
    let upload = |overwrite: bool, body: String| {
        call(
            Method::POST,
            format!("/api/services/import?overwrite={overwrite}"),
            &owner_token,
        )
        .header("content-type", "text/plain")
        .body(body)
    };
    let created = upload(false, definition.to_string()).send().await.unwrap();
    let status = created.status();
    let created: Value = created.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["created"], true);
    let id = created["id"].as_i64().unwrap() as i32;
    assert_eq!(
        created["messenger_config"]["settings"]["app_secret"],
        "********"
    );
    assert_eq!(created["file_share_config"]["service"], option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture"));
    let stored =
        || {
            sqlx::query_scalar::<_, String>(
        "SELECT messenger_config #>> '{settings,app_secret}' FROM public.services WHERE id=$1")
        .bind(id).fetch_one(&pool)
        };
    let secret = stored().await.unwrap();
    assert_ne!(secret, "synthetic-signing-value");
    let exported = call(
        Method::GET,
        format!("/api/services/{id}/export"),
        &owner_token,
    )
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .text()
    .await
    .unwrap();
    assert!(!exported.contains("synthetic-private-value"));
    assert!(!exported.contains(&secret));
    assert!(!exported.contains("global_params"));
    assert_eq!(
        upload(false, exported.clone())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let overwritten = upload(true, exported).send().await.unwrap();
    let status = overwritten.status();
    let overwritten: Value = overwritten.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{overwritten}");
    assert_eq!(overwritten["created"], false);
    assert_eq!(stored().await.unwrap(), secret);
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,singleton_key,active)
        VALUES($1,$2,0,true) RETURNING id",
    )
    .bind(id)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES($1,'obsolete','synthetic-retired')",
    )
    .bind(connection)
    .execute(&pool)
    .await
    .unwrap();
    let entry = Uuid::new_v4();
    let root = Uuid::new_v4();
    let uri = format!("{bridge}://");
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,node_kind,
        source_managed,managed_source_kind,managed_source_ref,content_hash,deletion_protected)
        VALUES($1,$2,'synthetic-root','Old name','directory',true,'file_catalogue',$3,repeat('a',64),true)")
        .bind(root).bind(agent).bind(entry.to_string()).execute(&pool).await.unwrap();
    let url = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_urls(id,memory_node_id,url) VALUES($1,$2,$3)")
        .bind(url)
        .bind(root)
        .bind(&uri)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,
        uri_key,generation,descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at,memory_url_id)
        VALUES($1,$2,$3,repeat('a',64),'synthetic',$4,repeat('b',64),1,'{}','','',true,now(),now(),$5)")
        .bind(entry).bind(agent).bind(connection).bind(&uri).bind(url).execute(&pool).await.unwrap();
    let change = |mode: &str| {
        call(Method::PUT, format!("/api/services/{id}"), &owner_token).json(
            &json!({"label":"Updated gateway","expected_mcp_auth_type":mode,"mcp_config":null}),
        )
    };
    assert_eq!(
        change("none").send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    change("bearer")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.connection_params WHERE connection_id=$1 AND param_name='obsolete')")
        .bind(connection).fetch_one(&pool).await.unwrap());
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT title FROM public.memory_revisions WHERE item_id=$1 AND revision=2"
        )
        .bind(root)
        .fetch_one(&pool)
        .await
        .unwrap(),
        "Updated gateway"
    );
    let system: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='work'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        call(
            Method::GET,
            format!("/api/services/{system}/export"),
            &owner_token
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::FORBIDDEN
    );

    assert_eq!(
        call(
            Method::GET,
            format!("/api/services/{system}/deletion-impact"),
            &owner_token
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::FORBIDDEN
    );
    let impact = || {
        call(
            Method::GET,
            format!("/api/services/{id}/deletion-impact"),
            &owner_token,
        )
        .send()
    };
    let remove = |version: &str| {
        call(
            Method::DELETE,
            format!("/api/services/{id}?cascade=true&expected_version={version}"),
            &owner_token,
        )
        .send()
    };
    assert_eq!(
        call(Method::DELETE, format!("/api/services/{id}"), &owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let waits = deletion::Waits::seed(&pool, id, connection, owner, agent, chat).await;
    let first: Value = impact()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["service_id"], id);
    waits.check_impact(&first);
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'reviewed','synthetic')")
        .bind(connection).execute(&pool).await.unwrap();
    assert_eq!(
        remove(first["version"].as_str().unwrap())
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let second: Value = impact()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        remove(second["version"].as_str().unwrap())
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    waits.check_rollback_and_suspend(&pool).await;
    assert_eq!(
        remove(second["version"].as_str().unwrap())
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.memory_items WHERE id=$1) AND NOT EXISTS(SELECT FROM public.connections WHERE id=$2)")
        .bind(root).bind(connection).fetch_one(&pool).await.unwrap());

    waits.check_settled(&pool).await;

    let create = |agent_id, params: Value| {
        call(Method::POST, "/api/connections".into(), &owner_token)
            .json(&json!({"service_id":service,"agent_id":agent_id,"params":params}))
    };
    assert_eq!(
        create(other_agent, json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        create(agent, json!({"label":"Forbidden override"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let r = create(
        agent,
        json!({"url":"https://calendar.example.invalid/local-path"}),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let account: Value = r.json().await.unwrap();
    let id = account["id"].as_i64().unwrap();
    let calendar_path = format!("/api/calendars?connection_id={id}");
    assert_eq!(
        call(Method::GET, calendar_path.clone(), &other_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let read = || call(Method::GET, calendar_path.clone(), &owner_token).send();
    let (a, b) = tokio::join!(read(), read());
    let read_calendar = async |r: Result<reqwest::Response, reqwest::Error>| -> Value {
        let response = r.unwrap();
        let status = response.status();
        let json = response.json().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{json}");
        json
    };
    let external = read_calendar(a).await;
    assert_eq!(external, read_calendar(b).await);
    assert_eq!(external.as_array().unwrap().len(), 1);
    assert_eq!(external[0]["label"], "Imposed name");
    assert_eq!(external[0]["origin"], "calendar.example.invalid");
    assert_eq!(external[0]["url_configured"], true);
    assert_eq!(external[0]["writable"], false);
    assert!(!external.to_string().contains("local-path"));
    let calendar_id = external[0]["id"].as_i64().unwrap();
    assert_eq!(
        call(
            Method::GET,
            format!("/api/calendars/{calendar_id}"),
            &other_token
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );
    let native: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,singleton_key,active)
         SELECT id,$1,0,true FROM public.services WHERE code='calendar'
         RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let personal = read_calendar(
        call(
            Method::GET,
            format!("/api/calendars?connection_id={native}"),
            &owner_token,
        )
        .send()
        .await,
    )
    .await;
    assert_eq!(personal[0]["source_kind"], "internal");
    assert_eq!(personal[0]["is_default"], true);
    assert_eq!(personal[0]["writable"], true);
    assert_eq!(personal[0]["origin"], "");
    let run = Uuid::new_v4();
    sqlx::query("INSERT INTO public.calendar_sync_runs (id,calendar_id,source_revision,stage,state,progress)
        VALUES ($1,$2,1,'complete','success',$3)")
        .bind(run).bind(i32::try_from(calendar_id).unwrap())
        .bind(json!({"server_reached":true,"network_phase":"download","transfer_completed":7,"downloaded":1}))
        .execute(&pool).await.unwrap();
    let run_path = format!("/api/calendars/{calendar_id}/sync-runs?run_id={run}&limit=500");
    let runs = read_calendar(
        call(Method::GET, run_path.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(runs[0]["id"], run.to_string());
    assert_eq!(runs[0]["progress"]["server_reached"], true);
    assert_eq!(runs[0]["progress"]["downloaded"], 1);
    assert_eq!(runs[0]["progress"]["network_phase"], Value::Null);
    assert_eq!(runs[0]["progress"]["transfer_completed"], 0);
    assert_eq!(
        call(Method::GET, run_path, &other_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let event = Uuid::new_v4();
    let local_calendar_id = i32::try_from(personal[0]["id"].as_i64().unwrap()).unwrap();
    let occurrence_body = json!({
        "uid":"synthetic-recurring-native","summary":"Synthetic recurring meeting",
        "start":"2027-03-21T09:00:00+01:00","end":"2027-03-21T09:30:00+01:00",
        "timezone":"Europe/Paris","rrule":"FREQ=WEEKLY;COUNT=3","reminder_minutes_before":15
    });
    let create_path = format!("/api/calendars/{local_calendar_id}/events");
    let response = call(Method::POST, create_path.clone(), &owner_token)
        .json(&occurrence_body)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let receipt: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let recurring_id = receipt["event_id"].as_str().unwrap();
    let recurring_path = format!("{create_path}/{recurring_id}");
    let response = call(Method::POST, create_path, &owner_token)
        .json(&occurrence_body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response.json::<Value>().await.unwrap()["event_id"],
        recurring_id
    );
    let grid_path = format!(
        "/api/calendars/events?agent_id={agent}&calendar_ids={local_calendar_id}&start=2027-03-20T00:00:00Z&end=2027-04-06T00:00:00Z"
    );
    let grid = read_calendar(
        call(Method::GET, grid_path.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(grid["total"], 3, "{grid}");
    assert_eq!(grid["items"][0]["start"], "2027-03-21T08:00:00Z");
    assert_eq!(grid["items"][1]["start"], "2027-03-28T07:00:00Z");
    assert_eq!(
        grid["items"][1]["recurrence_key"],
        "T:2027-03-28T07:00:00+00:00"
    );
    let key = grid["items"][1]["recurrence_key"].as_str().unwrap();
    let body = json!({"expected_revision":1,"scope":"occurrence","recurrence_key":key,
        "summary":"Moved meeting","start":"2027-03-28T10:00:00+02:00","end":"2027-03-28T10:30:00+02:00"});
    let denied = call(Method::PUT, recurring_path.clone(), &other_token)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    let receipt = read_calendar(
        call(Method::PUT, recurring_path.clone(), &owner_token)
            .json(&body)
            .send()
            .await,
    )
    .await;
    assert_eq!(receipt["revision"], 2);
    assert_eq!(
        call(Method::PUT, recurring_path.clone(), &owner_token)
            .json(&body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let detail = read_calendar(
        call(
            Method::GET,
            format!(
                "{recurring_path}?{}",
                url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("recurrence_key", key)
                    .finish()
            ),
            &owner_token,
        )
        .send()
        .await,
    )
    .await;
    assert_eq!(detail["summary"], "Moved meeting");
    assert_eq!(detail["start"], "2027-03-28T08:00:00Z");
    assert_eq!(detail["alarms"][0]["at"], "2027-03-28T07:45:00Z");
    let grid = read_calendar(
        call(Method::GET, grid_path.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(grid["items"][0]["start"], "2027-03-21T08:00:00Z");
    assert_eq!(grid["items"][1]["recurrence_key"], key);
    assert_eq!(grid["items"][2]["start"], "2027-04-04T07:00:00Z");
    let receipt = read_calendar(
        call(Method::DELETE, recurring_path.clone(), &owner_token)
            .json(&json!({"expected_revision":2,"scope":"occurrence","recurrence_key":key}))
            .send()
            .await,
    )
    .await;
    assert_eq!(receipt["revision"], 3);
    let grid = read_calendar(call(Method::GET, grid_path, &owner_token).send().await).await;
    assert_eq!(grid["items"][1]["status"], "CANCELLED");
    let versions = read_calendar(
        call(
            Method::GET,
            format!("{recurring_path}/history"),
            &owner_token,
        )
        .send()
        .await,
    )
    .await;
    assert_eq!(versions.as_array().unwrap().len(), 3);
    assert_eq!(versions[0]["revision"], 3);
    assert!(
        versions[0]["ical"]
            .as_str()
            .unwrap()
            .contains("STATUS:CANCELLED")
    );
    // An occurrence without a VALARM still has a default launch. Cancelling
    // the occurrence keeps its receipt, but must never queue another launch.
    let start = Utc::now() + TimeDelta::days(1);
    let fresh = call(
        Method::POST,
        format!("/api/calendars/{local_calendar_id}/events"),
        &owner_token,
    )
    .json(&json!({
        "summary":"Synthetic series without alarms","timezone":"UTC",
        "start":start,"end":start + TimeDelta::minutes(30),"rrule":"FREQ=DAILY;COUNT=2"
    }))
    .send()
    .await
    .unwrap();
    assert_eq!(fresh.status(), StatusCode::CREATED);
    let fresh = fresh.json::<Value>().await.unwrap();
    let fresh_id = fresh["event_id"].as_str().unwrap();
    let reminders = format!("/api/calendars/reminders?connection_id={native}&event_id={fresh_id}");
    let planned = read_calendar(
        call(Method::GET, reminders.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(planned["total"], 2);
    let first = &planned["items"][1];
    assert_eq!(first["action_key"], "event:start");
    let trigger = first["id"].as_str().unwrap();
    let cancelled = read_calendar(
        call(
            Method::DELETE,
            format!("/api/calendars/{local_calendar_id}/events/{fresh_id}"),
            &owner_token,
        )
        .json(&json!({
            "expected_revision":fresh["revision"],"scope":"occurrence",
            "recurrence_key":first["recurrence_key"]
        }))
        .send()
        .await,
    )
    .await;
    let journal = read_calendar(
        call(Method::GET, reminders.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(journal["items"][1]["state"], "cancelled");
    assert_eq!(journal["items"][0]["state"], "scheduled");
    let rejected = call(
        Method::POST,
        format!("/api/calendars/{local_calendar_id}/executions/{trigger}/relaunch"),
        &owner_token,
    )
    .json(&json!({
        "expected_event_revision":cancelled["revision"],"request_key":Uuid::new_v4()
    }))
    .send()
    .await
    .unwrap();
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert_eq!(
        read_calendar(call(Method::GET, reminders, &owner_token).send().await).await,
        journal,
    );
    // Stage a real Work dispatch using a synthetic model registration. No
    // inference worker is started, so the provider cannot be contacted.
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers(name,base_url,max_concurrent_calls)
        VALUES($1,'http://127.0.0.1:9/v1',1) RETURNING id",
    )
    .bind(format!("Synthetic Calendar {}", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let model:i32=sqlx::query_scalar("INSERT INTO public.llms(llm_provider_id,code,llm_name,label,cost_per_input_token,cost_per_output_token)
        VALUES($1,$2,'synthetic-calendar-model','Synthetic calendar',1000,2000) RETURNING id")
        .bind(provider).bind(format!("calendar-model-{}",Uuid::new_v4().simple())).fetch_one(&pool).await.unwrap();
    let profile:i32=sqlx::query_scalar("INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_standard_llm_id,text_low_llm_id)
        VALUES($1,'Synthetic Calendar',now(),now(),$2,$2) RETURNING id")
        .bind(format!("calendar-profile-{}",Uuid::new_v4().simple())).bind(model).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE public.agents SET agent_driver='internal',profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    let imminent = Utc::now() - TimeDelta::seconds(10);
    let response = call(
        Method::POST,
        format!("/api/calendars/{local_calendar_id}/events"),
        &owner_token,
    )
    .json(&json!({"summary":"Synthetic due reminder","start":imminent,
             "end":imminent+TimeDelta::minutes(20),"timezone":"UTC"}))
    .send()
    .await
    .unwrap();
    let status = response.status();
    let receipt: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    let due_event: Uuid = receipt["event_id"].as_str().unwrap().parse().unwrap();
    // The alarm is two hours late after downtime, but there are still two
    // hours to prepare. Admission must not be postponed until the deadline.
    let deadline = Utc::now() + TimeDelta::hours(2);
    let response = call(
        Method::POST,
        format!("/api/calendars/{local_calendar_id}/events"),
        &owner_token,
    )
    .json(&json!({"summary":"Synthetic advance reminder","start":deadline,
        "end":deadline+TimeDelta::minutes(20),"timezone":"UTC","reminder_minutes_before":240}))
    .send()
    .await
    .unwrap();
    let status = response.status();
    let advance: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{advance}");
    let advance_event: Uuid = serde_json::from_value(advance["event_id"].clone()).unwrap();
    let stop = CancellationToken::new();
    let worker = tokio::spawn(calendar::serve_dispatch(
        pool.clone(),
        Arc::new(
            Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)
                .unwrap(),
        ),
        stop.clone(),
    ));
    let result=tokio::time::timeout(std::time::Duration::from_secs(8),async {
        loop {
            let row:(Uuid,String,Option<Uuid>,bool)=sqlx::query_as(
                "SELECT id,status,work_id,completed_at IS NOT NULL FROM public.calendar_triggers WHERE event_id=$1"
            ).bind(due_event).fetch_one(&pool).await.unwrap();
            let pending:bool=sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.calendar_triggers
                 WHERE event_id=$1 AND status='scheduled' AND occurrence_at<=now())"
            ).bind(advance_event).fetch_one(&pool).await.unwrap();
            if row.1!="scheduled" && !pending { break row; }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }).await;
    stop.cancel();
    worker.await.unwrap();
    let (trigger, state, work, complete) = result.unwrap();
    let recovered: Vec<(String, bool, i64)> = sqlx::query_as(
        "SELECT t.status, t.occurrence_at<e.start_at, count(w.id)
         FROM public.calendar_triggers t JOIN public.calendar_events e ON e.id=t.event_id
         LEFT JOIN public.work w ON w.id=t.work_id AND w.data->>'calendar_trigger_id'=t.id::text
         WHERE t.event_id=$1 GROUP BY t.id,e.start_at",
    )
    .bind(advance_event)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(recovered, vec![("submitted".into(), true, 1)]);
    assert_eq!(state, "submitted");
    assert!(complete);
    let work = work.unwrap();
    assert_eq!(
        work,
        Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("galaris:work:{agent}:calendar:{trigger}").as_bytes()
        )
    );
    let staged: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.work_attempts WHERE work_id=$1")
            .bind(work)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(staged, 1);
    let encryption =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let ical = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:fixture\r\nDTSTART:20400101T090000Z\r\nDTEND:20400101T093000Z\r\nSUMMARY:Synthetic fixture\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let content = encryption.encrypt(ical);
    sqlx::query("INSERT INTO public.calendar_events (id,calendar_id,uid,content_encrypted,content_hash,start_at,end_at)
        VALUES ($1,$2,'fixture',$3,$4,'2040-01-01 09:00:00+00','2040-01-01 09:30:00+00')")
        .bind(event).bind(local_calendar_id).bind(&content).bind("0".repeat(64)).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.calendar_event_revisions (id,event_id,revision,content_encrypted,deleting)
        VALUES ($1,$2,1,$3,false)")
        .bind(Uuid::new_v4()).bind(event).bind(&content).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.calendar_actions (id,event_id,instructions_encrypted)
        VALUES ($1,$2,$3)",
    )
    .bind(Uuid::new_v4())
    .bind(event)
    .bind(encryption.encrypt("Synthetic instructions"))
    .execute(&pool)
    .await
    .unwrap();
    let paths = [
        ("history?limit=500", "ical", ical),
        ("actions", "instructions", "Synthetic instructions"),
    ];
    for (suffix, field, expected) in paths {
        let path = format!("/api/calendars/{local_calendar_id}/events/{event}/{suffix}");
        let response =
            read_calendar(call(Method::GET, path.clone(), &owner_token).send().await).await;
        assert_eq!(response[0][field], expected);
        assert_eq!(
            call(Method::GET, path, &other_token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(
                Method::GET,
                format!("/api/calendars/{calendar_id}/events/{event}/{suffix}"),
                &owner_token
            )
            .send()
            .await
            .unwrap()
            .status(),
            StatusCode::NOT_FOUND
        );
    }
    let exception = concat!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:fixture\r\n",
        "RECURRENCE-ID:20400102T090000Z\r\nDTSTART:20400102T100000Z\r\nDTEND:20400102T103000Z\r\n",
        "END:VEVENT\r\nEND:VCALENDAR\r\n",
    );
    sqlx::query("UPDATE public.calendar_events SET conflict=true,recurring=true WHERE id=$1")
        .bind(event)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.calendar_event_exceptions (id,event_id,recurrence_key,content_encrypted)
        VALUES ($1,$2,'2040-01-02T09:00:00+00:00',$3)")
        .bind(Uuid::new_v4()).bind(event).bind(encryption.encrypt(exception)).execute(&pool).await.unwrap();
    let conflict_path = format!("/api/calendars/{local_calendar_id}/conflicts?limit=500");
    let conflicts = read_calendar(
        call(Method::GET, conflict_path.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(conflicts[0]["event_id"], event.to_string());
    assert_eq!(conflicts[0]["remote_deleted"], true);
    let local = conflicts[0]["local_ical"].as_str().unwrap();
    assert!(local.contains("RECURRENCE-ID:20400102T090000Z\r\n"));
    assert_eq!(local.matches("BEGIN:VCALENDAR").count(), 1);
    assert_eq!(
        call(Method::GET, conflict_path, &other_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let completed = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work (id,agent_id,label,status,ai,cost)
        VALUES ($1,$2,'Synthetic finished reminder','SUCCESS',true,0),
               ($3,$4,'Synthetic unrelated work','SUCCESS',true,0)",
    )
    .bind(completed)
    .bind(agent)
    .bind(foreign)
    .bind(other_agent)
    .execute(&pool)
    .await
    .unwrap();
    let snapshot = encryption.encrypt(
        &json!({"agent_id":agent,"label":"Synthetic run","payload":{
            "event":{"summary":"Synthetic meeting"}
        }})
        .to_string(),
    );
    sqlx::query("INSERT INTO public.calendar_triggers
        (id,calendar_id,event_id,recurrence_key,action_key,launch_number,event_revision,fingerprint,event_uid,
         occurrence_at,work_id,status,dispatch_encrypted)
        VALUES ($1,$4,$5,'','event:start',0,1,$6,'fixture','2040-01-01 09:00:00+00',NULL,'error',$9),
               ($2,$4,$5,'','event:start',1,1,$7,'fixture','2040-01-01 09:01:00+00',$10,'submitted',$9),
               ($3,$4,$5,'','synthetic:foreign',0,1,$8,'fixture','2040-01-01 09:02:00+00',$11,'submitted',$9)")
        .bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(local_calendar_id).bind(event)
        .bind("1".repeat(64)).bind("2".repeat(64)).bind("3".repeat(64)).bind(snapshot)
        .bind(completed).bind(foreign).execute(&pool).await.unwrap();
    let reminders_path =
        format!("/api/calendars/reminders?connection_id={native}&event_id={event}&limit=500");
    let reminders = read_calendar(
        call(Method::GET, reminders_path.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(reminders["total"], 3);
    assert_eq!(reminders["items"][0]["state"], "unavailable");
    assert_eq!(reminders["items"][0]["task_uri"], Value::Null);
    assert_eq!(reminders["items"][1]["state"], "done");
    assert_eq!(
        reminders["items"][1]["task_uri"],
        format!("galaris://task/{completed}")
    );
    assert_eq!(reminders["items"][1]["event_summary"], "Synthetic meeting");
    assert_eq!(reminders["items"][2]["state"], "dispatch_error");
    assert_eq!(
        call(Method::GET, reminders_path, &other_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let summaries = read_calendar(
        call(
            Method::POST,
            "/api/calendars/execution-states".into(),
            &owner_token,
        )
        .json(
            &json!({"connection_id":native,"occurrences":[{"event_id":event,"recurrence_key":""}]}),
        )
        .send()
        .await,
    )
    .await;
    assert_eq!(summaries[0]["total"], 3);
    assert_eq!(summaries[0]["states"], json!({"done":1,"unavailable":1}));
    let path = format!("/api/connections/{id}/params");
    assert_eq!(
        call(Method::GET, path.clone(), &other_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let own: Value = call(Method::GET, path.clone(), &owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(own["params"]["url"], Value::Null);
    assert_eq!(own["configured_params"], json!(["url"]));
    assert_eq!(
        call(Method::POST, format!("{path}/bulk"), &owner_token)
            .json(&json!({"connection_id":id,"params":{
                "label":"rejected","url":"https://calendar.example.invalid/should-not-be-saved"
            }}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let stored:String=sqlx::query_scalar("SELECT param_value FROM public.connection_params WHERE connection_id=$1 AND param_name='url'")
      .bind(i32::try_from(id).unwrap()).fetch_one(&pool).await.unwrap();
    assert_eq!(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)
            .unwrap()
            .decrypt(&stored)
            .unwrap(),
        "https://calendar.example.invalid/local-path"
    );
    // Both resources remain visible after reopening through the Agenda API.
    let calendars = read_calendar(
        call(
            Method::GET,
            format!("/api/calendars?agent_id={agent}"),
            &owner_token,
        )
        .send()
        .await,
    )
    .await;
    assert_eq!(calendars.as_array().unwrap().len(), 2);
    let remote_code = format!("synthetic-oauth-{}", Uuid::new_v4().simple());
    let provider = call(Method::POST, "/api/services".into(), &owner_token)
        .json(&json!({
            "code":remote_code,"label":"Synthetic OAuth calendar","description":"",
            "connection_schema":{"params":{"client_id":{"type":"string"},"client_secret":{"type":"password"}}},
            "calendar_config":{"settings":{"source_kind":"google","auth_type":"oauth"},
                "param_map":{"client_id":"client_id","client_secret":"client_secret"}}
        })).send().await.unwrap();
    let status = provider.status();
    let provider: Value = provider.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{provider}");
    let connection = call(Method::POST, "/api/connections".into(), &owner_token)
        .json(&json!({"service_id":provider["id"],"agent_id":agent,
          "params":{"client_id":"synthetic-client","client_secret":"synthetic-oauth-secret"}}))
        .send()
        .await
        .unwrap();
    let status = connection.status();
    let connection: Value = connection.json().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{connection}");
    let oauth = format!("/api/connections/{}/oauth", connection["id"]);
    assert_eq!(
        call(
            Method::POST,
            format!("{oauth}/start?purpose=calendar"),
            &owner_token
        )
        .json(&json!({"browser_origin":"https://unrelated.example.invalid"}))
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let started = read_calendar(
        call(
            Method::POST,
            format!("{oauth}/start?purpose=calendar"),
            &owner_token,
        )
        .json(&json!({"browser_origin":"http://127.0.0.1:8486"}))
        .send()
        .await,
    )
    .await;
    let authorization = url::Url::parse(started["authorization_url"].as_str().unwrap()).unwrap();
    let pairs: std::collections::BTreeMap<_, _> =
        authorization.query_pairs().into_owned().collect();
    assert_eq!(authorization.host_str(), Some("accounts.google.com"));
    assert_eq!(pairs["client_id"], "synthetic-client");
    assert_eq!(
        pairs["redirect_uri"],
        "http://127.0.0.1:8486/connection/oauth-callback"
    );
    assert_eq!(pairs["code_challenge_method"], "S256");
    assert!(!authorization.as_str().contains("synthetic-oauth-secret"));
    let oauth_state = format!("{oauth}?purpose=calendar");
    let pending = read_calendar(
        call(Method::GET, oauth_state.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(pending["pending"], true);
    assert_eq!(pending["connected"], false);
    assert_eq!(
        call(Method::GET, oauth_state.clone(), &other_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let callback = |token| {
        call(Method::POST, format!("{oauth}/callback"), token)
            .json(&json!({"state":pairs["state"],"error":"access_denied"}))
    };
    assert_eq!(
        callback(&other_token).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        callback(&owner_token).send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let pending = read_calendar(
        call(Method::GET, oauth_state.clone(), &owner_token)
            .send()
            .await,
    )
    .await;
    assert_eq!(pending["pending"], false);
    assert_eq!(
        call(Method::DELETE, oauth_state, &owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    cancel.cancel();
    server.await.unwrap();
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_calendar_starts_linked_process_once_and_checks_live_authority() {
    crate::subscribe_scheduled_events();
    use crate::app::process::{scheduled_admission, scheduled_worker};

    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    crate::core::tls::install_default();
    let read_calendar = async |response: Result<reqwest::Response, reqwest::Error>| -> Value {
        response
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    };
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("calendar-process-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code IN ('CALENDAR_ACCESS','CALENDAR_EDIT','PROCESS_LAUNCH','PROCESS_READ','PERMISSION_DECIDE','PERMISSION_REVOKE')")
        .bind(role).execute(&pool).await.unwrap();
    let (owner, agent, email) = principal(&pool, role).await;
    let (other, _, other_email) = principal(&pool, role).await;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,singleton_key,active)
         SELECT id,$1,0,true FROM public.services WHERE code='calendar' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.services (code,label,description,connection_schema)
        VALUES ('galaris','Galaris','','{}'),('process','Processes','','{}') ON CONFLICT (code) DO NOTHING")
        .execute(&pool).await.unwrap();
    let workflow = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1">
      <process id="CalendarFlow" isExecutable="true">
        <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","variables":[
          {"name":"approved","type":"bool","nullable":false,"default":{"type":"bool","value":true}}
        ]}</g:workflow></extensionElements>
        <startEvent id="Start"><extensionElements><g:variables>{"inputs":["approved"]}</g:variables><g:config>{}</g:config></extensionElements></startEvent>
        <exclusiveGateway id="Choice"><extensionElements><g:config>{}</g:config></extensionElements></exclusiveGateway>
        <endEvent id="Yes"><extensionElements><g:variables>{"outputs":["approved"]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
        <endEvent id="No"/>
        <sequenceFlow id="StartToChoice" sourceRef="Start" targetRef="Choice"/>
        <sequenceFlow id="Chosen" sourceRef="Choice" targetRef="Yes"><conditionExpression>data.approved.value</conditionExpression></sequenceFlow>
        <sequenceFlow id="Fallback" sourceRef="Choice" targetRef="No"/>
      </process>
    </definitions>"#;
    let make_definition = || async {
        let code = format!("calendar-process-{}", Uuid::new_v4().simple());
        sqlx::query_scalar::<_, i32>(
            "WITH share AS (INSERT INTO public.share_configs(id,resource_kind)
                VALUES (gen_random_uuid(),'process') RETURNING id)
             INSERT INTO public.process_definitions (service_id,engine_process_id,label,code,bpmn_xml,agent_id,share_id,share_kind)
             SELECT s.id,$1,'Synthetic Calendar Process',$1,$2,$3,share.id,'process'
             FROM public.services s CROSS JOIN share WHERE s.code='galaris' RETURNING process_definitions.id",
        ).bind(code).bind(workflow).bind(agent).fetch_one(&pool).await.unwrap()
    };
    let allowed = make_definition().await;
    let revoked = make_definition().await;
    let automatic = make_definition().await;
    let approval_account: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,singleton_key,active)
         SELECT id,$1,0,true FROM public.services WHERE code='process' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();

    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let signature = params::auth_key(&pool, &encryption).await.unwrap();
    let auth = token(role, owner, &email, &signature);
    let other_auth = token(role, other, &other_email, &signature);
    let cancel = CancellationToken::new();
    let app = calendar::routes()
        .merge(connection::routes())
        .merge(crate::app::process::routes())
        .with_state(AppState {
            pool: pool.clone(),
            encryption: Some(encryption.clone()),
            secure_cookies: false,
            shutdown: cancel.clone(),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let stop = cancel.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    let client = Client::builder().no_proxy().build().unwrap();
    let feeds = read_calendar(
        client
            .get(format!("{host}/api/calendars?connection_id={connection}"))
            .bearer_auth(&auth)
            .send()
            .await,
    )
    .await;
    let calendar = feeds[0]["id"].as_i64().unwrap();
    let imminent = Utc::now() - TimeDelta::seconds(10);
    let create = async |definition: i32| {
        let response = client.post(format!("{host}/api/calendars/{calendar}/events"))
            .bearer_auth(&auth)
            .json(&json!({"summary":"Synthetic Process reminder","start":imminent,
                "end":imminent+TimeDelta::minutes(20),"timezone":"UTC","process_definition_id":definition}))
            .send().await.unwrap();
        let status = response.status();
        let receipt: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::CREATED, "{receipt}");
        receipt["event_id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap()
    };
    let allowed_event = create(allowed).await;
    let revoked_event = create(revoked).await;
    let automatic_event = create(automatic).await;
    sqlx::query("UPDATE public.calendar_events SET process_scheduled_by_agent=true WHERE id=$1")
        .bind(automatic_event)
        .execute(&pool)
        .await
        .unwrap();

    let dispatch = tokio::spawn(calendar::serve_dispatch(
        pool.clone(),
        encryption,
        cancel.clone(),
    ));
    let ids = [allowed_event, revoked_event, automatic_event];
    let admitted = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let rows: Vec<(Uuid,Uuid,String,Option<Uuid>,Option<Uuid>,Option<String>)> = sqlx::query_as(
                "SELECT event_id,id,status,process_run_id,work_id,error_message FROM public.calendar_triggers
                 WHERE event_id=ANY($1) AND completed_at IS NOT NULL",
            ).bind(&ids[..]).fetch_all(&pool).await.unwrap();
            if rows.len() == 3 { break rows; }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }).await.unwrap();
    let row = |event| admitted.iter().find(|r| r.0 == event).unwrap();
    let accepted = row(allowed_event);
    let run = accepted.3.unwrap();
    let blocked = row(automatic_event);
    assert_eq!(
        (&blocked.2[..], blocked.3, blocked.4, blocked.5.as_deref()),
        ("error", None, None, Some("process_unavailable"))
    );
    assert_eq!((&accepted.2[..], accepted.4), ("submitted", None));
    let lost = row(revoked_event).3.unwrap();

    // Replay the admission while the run is queued and prove there is still
    // just one run and one outbox job for the original trigger.
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        scheduled_admission::admit(&mut tx, crate::app::process::scheduled_admission::Launch { agent, definition: allowed, key: format!("event:calendar:{}", accepted.1), requester: None, automatic: false })
            .await
            .unwrap().0,
        run
    );
    tx.commit().await.unwrap();
    sqlx::query("UPDATE public.process_definitions SET archived=true WHERE id=$1")
        .bind(revoked)
        .execute(&pool)
        .await
        .unwrap();
    // An explicit grant is necessary for the same agent-scheduled contract.
    let capability_url = format!("{host}/api/connections/{approval_account}/capabilities");
    let policy = json!({"function_name":"process_start","state":"enabled"});
    let tools = read_calendar(
        client
            .get(format!(
                "{host}/api/connections/{approval_account}/functions"
            ))
            .bearer_auth(&auth)
            .send()
            .await,
    )
    .await;
    assert_eq!(tools["functions"][0]["name"], "process_start");
    assert_eq!(tools["functions"][0]["effective_state"], "ask");
    assert_eq!(tools["functions"][0]["conversation_enabled"], false);
    let denied = client
        .put(&capability_url)
        .bearer_auth(&other_auth)
        .json(&policy)
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    let global = client
        .put(&capability_url)
        .bearer_auth(&auth)
        .json(&json!({"function_name":"process_start","state":"enabled","global_policy":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(global.status(), StatusCode::FORBIDDEN);
    let saved = read_calendar(
        client
            .put(&capability_url)
            .bearer_auth(&auth)
            .json(&policy)
            .send()
            .await,
    )
    .await;
    assert_eq!(saved["effective_state"], "enabled");
    assert_eq!(saved["default_state"], "ask");
    let permissions = read_calendar(
        client
            .get(format!(
                "{host}/api/connections/function-permissions?agent_id={agent}"
            ))
            .bearer_auth(&auth)
            .send()
            .await,
    )
    .await;
    assert_eq!(permissions["total"], 1);
    assert_eq!(permissions["items"][0]["capability_name"], "process_start");
    let mut tx = pool.begin().await.unwrap();
    let auto_run =
        scheduled_admission::admit(&mut tx, crate::app::process::scheduled_admission::Launch { agent, definition: automatic, key: format!("event:calendar:{}", Uuid::new_v4()), requester: None, automatic: true })
            .await
            .unwrap().0;
    tx.commit().await.unwrap();
    let saved = read_calendar(
        client
            .put(&capability_url)
            .bearer_auth(&auth)
            .json(&json!({"function_name":"process_start","state":"disabled"}))
            .send()
            .await,
    )
    .await;
    assert_eq!(saved["effective_state"], "disabled");

    let worker = tokio::spawn(scheduled_worker::serve(pool.clone(), cancel.clone()));
    let observed = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let terminal: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM public.process_runs WHERE id=ANY($1) AND status IN ('success','error')",
            ).bind(&[run,lost,auto_run][..]).fetch_one(&pool).await.unwrap();
            if terminal == 3 { break; }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }).await;
    assert!(observed.is_ok());
    let output: Value = sqlx::query_scalar(
        "SELECT output FROM public.process_runs WHERE id=$1 AND status='success'",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(output, json!({"approved":{"type":"bool","value":true}}));
    let nodes: Vec<String> = sqlx::query_scalar(
        "SELECT node_key FROM public.process_node_runs
        WHERE run_id=$1 AND status='success' ORDER BY admission_order",
    )
    .bind(run)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(nodes, ["Start", "Choice", "Yes"]);
    let jobs: Vec<String> = sqlx::query_scalar("SELECT j.status FROM public.process_start_jobs j JOIN public.process_runs r ON r.id=j.run_id
        WHERE r.launcher_agent_id=$1 AND r.idempotency_key=$2")
        .bind(agent).bind(format!("event:calendar:{}",accepted.1)).fetch_all(&pool).await.unwrap();
    assert_eq!(jobs, ["done"]);
    let failures: Vec<String> = sqlx::query_scalar(
        "SELECT error_code FROM public.process_runs WHERE id=ANY($1) AND status='error'",
    )
    .bind(&[lost, auto_run][..])
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        failures,
        [
            "process_unavailable",
            "process_unavailable"
        ]
    );
    let reminders = read_calendar(
        client
            .get(format!(
                "{host}/api/calendars/reminders?connection_id={connection}&event_id={allowed_event}"
            ))
            .bearer_auth(&auth)
            .send()
            .await,
    )
    .await;
    assert_eq!(reminders["items"][0]["state"], "done");
    assert_eq!(reminders["items"][0]["process_run_id"], run.to_string());
    let path = format!("{host}/api/processes/internal/runs/{run}");
    let inspector = read_calendar(client.get(&path).bearer_auth(&auth).send().await).await;
    assert_eq!(inspector["status"], "success");
    assert_eq!(inspector["output"], output);
    assert_eq!(inspector["operational"]["progress"]["completed"], 3);
    let activity = read_calendar(
        client
            .get(format!("{path}/activities/Yes"))
            .bearer_auth(&auth)
            .send()
            .await,
    )
    .await;
    assert_eq!(activity["total"], 1);
    assert_eq!(activity["items"][0]["id"], inspector["nodes"][2]["id"]);
    let node = activity["items"][0]["id"].as_str().unwrap();
    let node = read_calendar(
        client
            .get(format!("{path}/nodes/{node}"))
            .bearer_auth(&auth)
            .send()
            .await,
    )
    .await;
    assert_eq!(node["node_key"], "Yes");
    assert_eq!(node["output"], output);
    let metrics = read_calendar(
        client
            .get(format!("{path}/metrics"))
            .bearer_auth(&auth)
            .send()
            .await,
    )
    .await;
    assert_eq!(metrics["direct"]["calls"], 0);
    assert!(
        metrics["nodes"]["Yes"]["duration_seconds"]
            .as_f64()
            .unwrap()
            >= 0.0
    );
    let children = read_calendar(
        client
            .get(format!("{path}/children"))
            .bearer_auth(&auth)
            .send()
            .await,
    )
    .await;
    assert_eq!(children["total"], 0);
    assert_eq!(
        client
            .get(path)
            .bearer_auth(&other_auth)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    cancel.cancel();
    dispatch.await.unwrap();
    worker.await.unwrap();
    server.await.unwrap();
}
