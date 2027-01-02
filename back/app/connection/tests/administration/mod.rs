use std::sync::Arc;

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::Client;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::core::{crypto::Encryption, params};

struct Fixture {
    pool: PgPool,
    client: Client,
    token: String,
    base: String,
    service_code: String,
    service_id: i32,
    agents: Vec<i32>,
    accounts: Vec<i32>,
    server: tokio::task::JoinHandle<()>,
    title: i32,
    role: i32,
    owner: i32,
    other: i32,
    retired_fixture: String,
}

impl Fixture {
    async fn close(self) {
        self.server.abort();
        let mut db = self.pool.begin().await.unwrap();
        for (table, ids) in [
            ("connections", self.accounts),
            ("agents", self.agents),
            ("titles", vec![self.title]),
            ("services", vec![self.service_id]),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM public.{table} WHERE id=ANY($1)")))
                .bind(ids)
                .execute(&mut *db)
                .await
                .unwrap();
        }
        sqlx::query("DELETE FROM public.assignments WHERE role_id=$1")
            .bind(self.role)
            .execute(&mut *db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM public.roles WHERE id=$1")
            .bind(self.role)
            .execute(&mut *db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM public.users WHERE id=ANY($1)")
            .bind(vec![self.owner, self.other])
            .execute(&mut *db)
            .await
            .unwrap();
        db.commit().await.unwrap();
    }

    async fn find(&self, name: &str, value: &str) -> Value {
        let mut url = url::Url::parse(&format!("{}/find-by-param", self.base)).unwrap();
        url.query_pairs_mut()
            .append_pair("service_id", &self.service_id.to_string())
            .append_pair("param_name", name)
            .append_pair("param_value", value);
        self.client
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_and_connections_http_permission_options_exclude_inactive_before_pagination()
 {
    let fixture = fixture(crate::app::connection::test_routes(
        "https://app.example.invalid".into(),
    ))
    .await;
    let Fixture {
        client,
        token,
        base,
        accounts,
        agents,
        service_id,
        service_code,
        ..
    } = &fixture;
    let options = |skip| {
        client
            .get(format!("{base}/permission-options?limit=1&skip={skip}"))
            .bearer_auth(token)
            .send()
    };
    let before: Value = options(0)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        before,
        json!([{
            "id":accounts[3],"service_id":service_id,"agent_id":agents[3],"active":true,
            "service_code":service_code,"service_label":"Synthetic permission selector",
            "service_can_edit":true,"service_can_disable":true,"service_icon":null,
        }])
    );
    let second: Value = options(1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second, json!([]));

    // A failed parameter batch cannot accidentally activate a connection.
    let failed = client
        .patch(format!("{base}/{}", accounts[0]))
        .bearer_auth(token)
        .json(&json!({"active":true,"params":{"host":"example.invalid","password":"********"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status(), 422);
    let after_failure: Value = options(0).await.unwrap().json().await.unwrap();
    assert_eq!(after_failure, before);
    let foreign = client
        .delete(format!("{base}/{}", accounts[1]))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 404);
    let reset = client
        .put(format!("{base}/{}/management-scope", accounts[3]))
        .bearer_auth(token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(reset.status(), 422);

    let update = |host: &str, password: &str| {
        client
            .patch(format!("{base}/{}", accounts[0]))
            .bearer_auth(token)
            .json(&json!({"active":true,"params":{"host":host,"password":password}}))
            .send()
    };
    let versions = || {
        sqlx::query_as::<_, (String, String, i32, String)>(
            "SELECT c.xmin::text,p.param_name,p.id,p.xmin::text FROM public.connections c
             JOIN public.connection_params p ON p.connection_id=c.id
             WHERE c.id=$1 ORDER BY p.param_name",
        )
        .bind(accounts[0])
        .fetch_all(&fixture.pool)
    };
    update("example.invalid", "synthetic password")
        .await.unwrap().error_for_status().unwrap();
    let initial = versions().await.unwrap();
    assert_eq!(initial.len(), 2);
    // Replaying the same patch must not rewrite either the account or a
    // sealed password, even if the client submits the plaintext again.
    for password in ["synthetic password", "********"] {
        update("example.invalid", password)
            .await.unwrap().error_for_status().unwrap();
        assert_eq!(versions().await.unwrap(), initial);
    }
    update("changed.example.invalid", "********")
        .await.unwrap().error_for_status().unwrap();
    let changed = versions().await.unwrap();
    assert_eq!(changed[0].2, initial[0].2);
    assert_ne!(changed[0].3, initial[0].3);
    assert_eq!(changed[1], initial[1]);
    let first: Value = options(0)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first[0]["id"], accounts[0]);
    let second: Value = options(1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second, before);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_and_connections_http_lookup_uses_effective_values_and_hides_secrets() {
    let fixture = fixture(crate::app::connection::test_routes(
        "https://app.example.invalid".into(),
    ))
    .await;
    let [managed, outsider, archived, inherited]: [i32; 4] =
        fixture.accounts.clone().try_into().unwrap();
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value) VALUES
         ($1,'host','local.example.invalid'),($2,'host','local.example.invalid'),
         ($3,'host','local.example.invalid'),($4,'host',''),
         ($1,'password','synthetic-legacy-placeholder'),($1,'retired',$5)",
    )
    .bind(managed)
    .bind(outsider)
    .bind(archived)
    .bind(inherited)
    .bind(&fixture.retired_fixture)
    .execute(&fixture.pool)
    .await
    .unwrap();
    let get = |path: &str| {
        fixture
            .client
            .get(format!("{}{path}", fixture.base))
            .bearer_auth(&fixture.token)
            .send()
    };
    let active: Value = get("?active_only=1").await.unwrap().json().await.unwrap();
    assert_eq!(
        active,
        json!([{
            "id":inherited,"service_id":fixture.service_id,"agent_id":fixture.agents[3],"active":true
        }])
    );
    assert_eq!(get("?limit=501").await.unwrap().status(), 200);
    assert_eq!(get("?limit=0").await.unwrap().status(), 422);
    assert_eq!(get("?active_only=bad").await.unwrap().status(), 422);
    let overview: Value = get("/overview").await.unwrap().json().await.unwrap();
    assert_eq!(overview.as_array().unwrap().len(), 2);
    assert_eq!(overview[0]["id"], managed);
    let redacted = json!({"host":"local.example.invalid","password":null,"retired":null});
    assert_eq!(overview[0]["params"], redacted);
    let params: Value = get(&format!("/{managed}/params?decrypt=true"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(params["params"], redacted);
    assert_eq!(params["configured_params"], json!(["password", "retired"]));
    for (name, value) in [
        ("host", json!("local.example.invalid")),
        ("password", Value::Null),
        ("retired", Value::Null),
    ] {
        let param: Value = get(&format!("/{managed}/params/{name}"))
            .await.unwrap().error_for_status().unwrap().json().await.unwrap();
        assert_eq!(param["param_name"], name);
        assert_eq!(param["param_value"], value);
        assert!(param["id"].as_i64().is_some_and(|id| id > 0));
    }
    assert_eq!(get(&format!("/{managed}/params/absent")).await.unwrap().status(), 404);
    for id in [outsider, archived] {
        for suffix in ["", "/params", "/params/host"] {
            assert_eq!(get(&format!("/{id}{suffix}")).await.unwrap().status(), 404);
        }
    }
    assert_eq!(
        fixture.find("host", "local.example.invalid").await,
        json!({"agent_ids":[fixture.agents[0]],"count":1})
    );
    assert_eq!(
        fixture.find("host", "shared.example.invalid").await,
        json!({"agent_ids":[fixture.agents[3]],"count":1})
    );
    let none = json!({"agent_ids":[],"count":0});
    assert_eq!(
        fixture
            .find("password", "synthetic-legacy-placeholder")
            .await,
        none
    );
    assert_eq!(
        fixture.find("retired", &fixture.retired_fixture).await,
        none
    );

    // Historical sender matching includes all archived and inactive
    // accounts, even outside the caller's ordinary account editor.
    let service = fixture.service_id;
    let senders = [
        (service, "host", "shared.example.invalid"),
        (service, "host", "local.example.invalid"),
        (service, "password", "synthetic-legacy-placeholder"),
        (service, "retired", fixture.retired_fixture.as_str()),
        (-1, "host", "shared.example.invalid"),
        (service, "host", "shared.example.invalid"),
    ];
    let mut snapshot = fixture.pool.begin().await.unwrap();
    assert_eq!(
        read::messenger_agent_senders(&mut snapshot, &senders).await.unwrap(),
        [true, false, false, false, false, true]
    );
    snapshot.rollback().await.unwrap();

    sqlx::query("UPDATE public.services SET global_params=jsonb_set(global_params,'{host,forced}','true') WHERE id=$1")
        .bind(fixture.service_id).execute(&fixture.pool).await.unwrap();
    assert_eq!(fixture.find("host", "local.example.invalid").await, none);
    let mut snapshot = fixture.pool.begin().await.unwrap();
    assert_eq!(
        read::messenger_agent_senders(&mut snapshot, &senders).await.unwrap(),
        [false; 6]
    );
    snapshot.rollback().await.unwrap();
    assert_eq!(
        fixture.find("host", "shared.example.invalid").await,
        json!({"agent_ids":[fixture.agents[0],fixture.agents[3]],"count":2})
    );
    // The global management scope retains historical function decisions.
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
         VALUES ($1,'synthetic_read',true,'enabled')",
    )
    .bind(archived)
    .execute(&fixture.pool)
    .await
    .unwrap();
    let path = format!("/function-permissions?agent_id={}", fixture.agents[2]);
    let local: Value = get(&path).await.unwrap().json().await.unwrap();
    assert_eq!(local, json!({"total":0, "items":[]}));
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='AGENT_MANAGE_ALL'",
    )
    .bind(fixture.role)
    .execute(&fixture.pool)
    .await
    .unwrap();
    let global: Value = get(&path).await.unwrap().json().await.unwrap();
    assert_eq!(global["total"], 1);
    assert_eq!(global["items"][0]["connection_id"], archived);
    fixture.close().await;
}

async fn fixture(router: Router<AppState>) -> Fixture {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let marker = Uuid::new_v4().simple();
    let owner_email = format!("connection-selector-{marker}@example.invalid");
    let other_email = format!("other-selector-{marker}@example.invalid");
    let owner: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(&owner_email)
    .fetch_one(&pool)
    .await
    .unwrap();
    let other: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(&other_email)
    .fetch_one(&pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("selector-{marker}"))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('PERMISSION_ACCESS','CONNECTION_EDIT')",
    )
    .bind(role)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1,$3,true), ($2,$3,true)")
        .bind(owner).bind(other).bind(role).execute(&pool).await.unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label, gender) VALUES ($1,'N') RETURNING id",
    )
    .bind(format!("Synthetic selector {marker}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let service_code = format!("selector-{marker}");
    let service_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema,global_params)
         VALUES ($1, 'Synthetic permission selector', '', $2, $3) RETURNING id",
    )
    .bind(&service_code)
    .bind(json!({"params":{"host":{"type":"string"},"password":{"type":"password"},"retired":{"type":"string"}}}))
    .bind(json!({"host":{"value":"shared.example.invalid","forced":false}}))
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut agents = Vec::new();
    let mut accounts = Vec::new();
    for (index, (owner, active, archived)) in [
        (owner, false, false),
        (other, true, false),
        (owner, true, true),
        (owner, true, false),
    ]
    .into_iter()
    .enumerate()
    {
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents (user_id,title_id,code,first_name,last_name,deleted_at)
             VALUES ($1,$2,$3,'Synthetic','Selector',CASE WHEN $4 THEN now() END) RETURNING id",
        )
        .bind(owner)
        .bind(title)
        .bind(format!("selector-{marker}-{index}"))
        .bind(archived)
        .fetch_one(&pool)
        .await
        .unwrap();
        agents.push(agent);
        accounts.push(sqlx::query_scalar::<_, i32>(
            "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,$3) RETURNING id",
        ).bind(service_id).bind(agent).bind(active).fetch_one(&pool).await.unwrap());
    }

    let encryption = Arc::new(
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap(),
    );
    let retired_fixture = encryption.encrypt("synthetic retired configuration");
    let signing_key = params::auth_key(&pool, &encryption).await.unwrap();
    let token = encode(
        &Header::default(),
        &json!({"sub":owner_email,"user_id":owner,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(signing_key.as_bytes()).expect("valid test signing key"),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/connections", listener.local_addr().unwrap());
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown,
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, router.with_state(state))
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    Fixture {
        pool,
        client,
        token,
        base,
        service_code,
        service_id,
        agents,
        accounts,
        server,
        title,
        role,
        owner,
        other,
        retired_fixture,
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_services_and_connections_http_oauth_rechecks_scope_and_consumes_callbacks() {
    let f = fixture(crate::app::connection::oauth::routes()).await;
    let id = f.accounts[3];
    let oauth = format!("{}/{id}/oauth", f.base);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let issuer = origin.clone();
    let devices = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mode = devices.clone();
    let disconnect = f.client.clone();
    let path = oauth.clone();
    let session = f.token.clone();
    let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = retired.clone();
    let provider = Router::new()
        .route("/mcp",axum::routing::get(||async{StatusCode::UNAUTHORIZED}))
        .route("/.well-known/oauth-authorization-server",axum::routing::get(move||async move{
            if mode.load(std::sync::atomic::Ordering::SeqCst){
                return Json(json!({"issuer":issuer,"authorization_endpoint":format!("{issuer}/authorize"),
                "token_endpoint":format!("{issuer}/token"),"registration_endpoint":format!("{issuer}/register"),
                "device_authorization_endpoint":format!("{issuer}/device"),
                "grant_types_supported":["urn:ietf:params:oauth:grant-type:device_code"]}));
            }
            Json(json!({"issuer":issuer,"authorization_endpoint":format!("{issuer}/authorize"),
                "token_endpoint":format!("{issuer}/token"),"registration_endpoint":format!("{issuer}/register"),
                "response_types_supported":["code"],"code_challenge_methods_supported":["S256"]}))
        }))
        .route("/register",axum::routing::post(|Json(mut data):Json<Value>|async move{
            data["client_id"]=json!("synthetic-client");
            Json(data)
        }))
        .route("/device",axum::routing::post(||async {
            Json(json!({"device_code":"synthetic-private-device","user_code":"ABCD",
                "verification_uri":"https://example.invalid/confirm","expires_in":300,"interval":60}))
        }))
        .route("/token", axum::routing::post(move |body: String| {
            let request = disconnect.delete(&path).bearer_auth(&session);
            let observed = observed.clone();
            async move {
                assert!(body.contains("code_verifier="));
                if body.contains("code=synthetic-late") {
                    let result = request.timeout(std::time::Duration::from_secs(8))
                        .send().await.unwrap();
                    assert_eq!(result.status(), StatusCode::NO_CONTENT);
                    observed.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Json(json!({"token_type":"Bearer","access_token":"synthetic-private-grant","expires_in":900}))
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    sqlx::query("UPDATE services SET mcp_config=$1, can_disable=true WHERE id=$2")
        .bind(json!({"type":"http","url":format!("{origin}/mcp"),"auth":{"type":"oauth"}}))
        .bind(f.service_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let status = || f.client.get(&oauth).bearer_auth(&f.token).send();
    let get = || async {
        status()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    assert_eq!(get().await["connected"], false);
    assert_eq!(
        f.client
            .get(format!("{}/{}/oauth", f.base, f.accounts[1]))
            .bearer_auth(&f.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let started: Value = f
        .client
        .post(format!("{oauth}/start"))
        .bearer_auth(&f.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let url = url::Url::parse(started["authorization_url"].as_str().unwrap()).unwrap();
    let params = url
        .query_pairs()
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(get().await["pending"], true);
    let body = json!({"code":"synthetic-code","state":params["state"]});
    let callback = || {
        f.client
            .post(format!("{oauth}/callback"))
            .bearer_auth(&f.token)
            .json(&body)
            .send()
    };
    assert_eq!(callback().await.unwrap().status(), StatusCode::NO_CONTENT);
    assert!(!callback().await.unwrap().status().is_success());
    let after = get().await;
    assert_eq!(after["connected"], true);
    assert!(!after.to_string().contains("synthetic-private-grant"));
    let stored: String =
        sqlx::query_scalar("SELECT \"grant\" FROM connection_oauth WHERE connection_id=$1")
            .bind(id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert!(!stored.contains("synthetic-private-grant"));
    assert_eq!(
        f.client
            .delete(&oauth)
            .bearer_auth(&f.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(get().await["connected"], false);
    // The provider completes after a real disconnect. The first transaction
    // must release the account lock and the late token must never reconnect it.
    let second: Value = f.client.post(format!("{oauth}/start")).bearer_auth(&f.token)
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let second_url = url::Url::parse(second["authorization_url"].as_str().unwrap()).unwrap();
    let nonce = second_url.query_pairs().find(|(k, _)| k == "state").unwrap().1;
    let late = f.client.post(format!("{oauth}/callback")).bearer_auth(&f.token)
        .json(&json!({"state":nonce, "code":"synthetic-late"}))
        .send().await.unwrap();
    assert!(retired.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(late.status(), StatusCode::BAD_REQUEST);
    assert_eq!(get().await["connected"], false);
    assert_eq!(get().await["pending"], false);

    devices.store(true, std::sync::atomic::Ordering::SeqCst);
    let prompt: Value = f
        .client
        .post(format!("{oauth}/start"))
        .bearer_auth(&f.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prompt["method"], "device");
    assert!(!prompt.to_string().contains("synthetic-private-device"));
    let poll = || {
        f.client
            .post(format!("{oauth}/device"))
            .bearer_auth(&f.token)
            .json(&json!({"state":prompt["device"]["state"]}))
            .send()
    };
    let waiting: Value = poll()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(waiting["connected"], false);
    assert_eq!(get().await["pending"], true);

    // Batch retirement consumes this MCP poll, leaves an independent
    // Calendar redirect untouched, and clears only the MCP part of a dual grant.
    let key = Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let pending = key.encrypt(r#"{"grant":{"purpose":"calendar"}}"#);
    let mut tx = f.pool.begin().await.unwrap();
    sqlx::query(
        r#"INSERT INTO public.connection_oauth(connection_id,"grant",calendar_grant,pending)
           VALUES ($1,$2,$2,$3), ($4,$2,NULL,NULL)"#,
    )
    .bind(f.accounts[0]).bind(&stored).bind(&pending).bind(f.accounts[1])
    .execute(&mut *tx).await.unwrap();
    crate::app::connection::retire_service_auth(&mut tx, f.service_id, &[], Some(&key))
        .await.unwrap();
    let remaining = sqlx::query_as::<_, (i32, bool, bool, bool)>(
        r#"SELECT connection_id,"grant" IS NULL,calendar_grant=$2,pending=$3
           FROM public.connection_oauth WHERE connection_id=ANY($1)"#,
    )
    .bind(&f.accounts).bind(&stored).bind(&pending).fetch_all(&mut *tx).await.unwrap();
    assert_eq!(remaining, [(f.accounts[0], true, true, true)]);
    tx.rollback().await.unwrap();
    assert_eq!(
        f.client
            .delete(&oauth)
            .bearer_auth(&f.token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(poll().await.unwrap().status(), StatusCode::BAD_REQUEST);
    server.abort();
    f.close().await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_connection_diagnostics_route_each_protocol_only_for_visible_accounts() {
    let fixture = fixture(crate::app::connection::test_routes(
        "https://app.example.invalid".into(),
    )).await;
    // Missing provider settings keep this diagnostic entirely local.
    sqlx::query(
        "UPDATE public.services SET calendar_config='{}', messenger_config='{\"service\":\"internal\"}'
         WHERE id=$1",
    )
    .bind(fixture.service_id)
    .execute(&fixture.pool)
    .await
    .unwrap();
    let check = |id: i32| fixture.client
        .post(format!("{}/{id}/test", fixture.base))
        .bearer_auth(&fixture.token)
        .header("Accept-Language", "en")
        .send();
    assert_eq!(check(fixture.accounts[1]).await.unwrap().status(), 404);
    for index in [0, 3] {
        let report: Value = check(fixture.accounts[index]).await.unwrap()
            .error_for_status().unwrap().json().await.unwrap();
        assert_eq!(report["status"], "error");
        let checks = report["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[0]["protocol"], "calendar");
        assert_eq!(checks[0]["status"], "error");
        assert_eq!(checks[1]["protocol"], "messenger");
        assert_eq!(checks[1]["status"], "unsupported");
        assert_eq!(checks[1]["message"].as_str().unwrap().contains("Activate"), index == 0);
    }
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_services_and_connections_http_inventory_rechecks_permission_kind_and_grants() {
    use axum::response::IntoResponse;
    async fn inventory(Json(call): Json<Value>) -> axum::response::Response {
        let result = match call["method"].as_str().unwrap() {
            "initialize" => {
                json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{},"prompts":{},"resources":{}}})
            }
            "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
            "tools/list" => json!({"tools":[{"name":"lookup","description":"Synthetic lookup"}]}),
            "resources/list" => json!({"resources":[{"uri":"example://record/1"}]}),
            "resources/templates/list" => json!({"resourceTemplates":[]}),
            "prompts/list" => json!({"prompts":[{"name":"lookup"}]}),
            _ => return StatusCode::BAD_REQUEST.into_response(),
        };
        Json(json!({"jsonrpc":"2.0","id":call["id"],"result":result})).into_response()
    }
    let fixture = fixture(
        crate::workspace_fixtures::administration_routes(),
    )
    .await;
    // Managing accounts alone does not grant access to Service configuration.
    let catalogue = fixture
        .base
        .replace("/api/connections", "/api/services/capabilities");
    assert_eq!(
        fixture
            .client
            .get(&catalogue)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        fixture
            .client
            .get(&catalogue)
            .bearer_auth(&fixture.token)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    for (service, message) in [
        (-1, "Service -1 not found".to_owned()),
        (
            fixture.service_id,
            format!("Service {} has no MCP configuration", fixture.service_id),
        ),
    ] {
        let preview: Value = fixture
            .client
            .post(format!("{}/test-mcp-tools", fixture.base))
            .bearer_auth(&fixture.token)
            .header("Accept-Language", "en")
            .json(&json!({"service_id":service}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            preview,
            json!({"success":false,"tools":[],"message":message})
        );
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/mcp", post(inventory)))
            .await
            .unwrap();
    });
    sqlx::query("UPDATE public.services SET mcp_config=$1 WHERE id=$2")
        .bind(json!({"type":"http","url":url}))
        .bind(fixture.service_id)
        .execute(&fixture.pool)
        .await
        .unwrap();
    let check = |id: i32| {
        fixture
            .client
            .post(format!("{}/{id}/test", fixture.base))
            .bearer_auth(&fixture.token)
            .send()
    };
    assert_eq!(check(fixture.accounts[1]).await.unwrap().status(), 404);
    let diagnostic: Value = check(fixture.accounts[0])
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(diagnostic["status"], "success");
    assert_eq!(diagnostic["checks"][0]["protocol"], "mcp");
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT active FROM public.connections WHERE id=$1")
            .bind(fixture.accounts[0])
            .fetch_one(&fixture.pool)
            .await
            .unwrap()
    );
    let preview: Value = fixture
        .client
        .post(format!("{}/test-mcp-tools", fixture.base))
        .bearer_auth(&fixture.token)
        .json(&json!({"service_id":fixture.service_id}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        preview["tools"],
        json!([{"name":"lookup","description":"Synthetic lookup"}])
    );
    let id = fixture.accounts[3];
    let set = |state: &str| {
        fixture
            .client
            .put(format!("{}/{id}/capabilities", fixture.base))
            .bearer_auth(&fixture.token)
            .json(&json!({"function_name":"lookup","capability_kind":"prompt","state":state}))
            .send()
    };
    assert_eq!(set("disabled").await.unwrap().status(), 403);
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='PERMISSION_REVOKE'",
    )
    .bind(fixture.role)
    .execute(&fixture.pool)
    .await
    .unwrap();
    assert_eq!(set("disabled").await.unwrap().status(), 200);
    assert_eq!(set("enabled").await.unwrap().status(), 403);
    let list: Value = fixture
        .client
        .get(format!("{}/{id}/functions", fixture.base))
        .bearer_auth(&fixture.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let items = list["functions"].as_array().unwrap();
    let find = |kind: &str| {
        items
            .iter()
            .find(|row| row["name"] == "lookup" && row["capability_kind"] == kind)
            .unwrap()
    };
    assert_eq!(find("prompt")["effective_state"], "disabled");
    assert_eq!(find("tool")["effective_state"], "enabled");
    assert!(items.iter().any(|row| row["name"] == "example://record/1"));
    {
        use crate::app::connection::capabilities::{self, Capability, Kind, State};
        let mut tx = fixture.pool.begin().await.unwrap();
        let declarations = [Kind::Tool, Kind::Prompt, Kind::Tool].map(|kind| Capability {
            name: "lookup",
            kind,
            default: State::Enabled,
            native: false,
        });
        let policies = capabilities::tool_policies(
            &mut tx, fixture.service_id, Some(id), &declarations,
        )
        .await
        .unwrap();
        assert_eq!(policies.len(), declarations.len());
        for (declaration, policy) in declarations.iter().zip(policies) {
            let single = capabilities::resolve(&mut tx, id, fixture.service_id, *declaration)
                .await
                .unwrap();
            assert_eq!(json!(policy), json!(single));
        }
        assert!(matches!(
            capabilities::tool_policies(&mut tx, -1, Some(id), &declarations).await,
            Err(capabilities::Error::Missing)
        ));
        tx.rollback().await.unwrap();
    }
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='SERVICE_ACCESS'",
    )
    .bind(fixture.role)
    .execute(&fixture.pool)
    .await
    .unwrap();
    let catalogue: Vec<Value> = fixture
        .client
        .get(&catalogue)
        .bearer_auth(&fixture.token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(catalogue.iter().any(|item| item["code"] == "mail"
        && item["protocols"][0]["value"] == "imap_smtp.mail"));
    let discover = || {
        fixture
            .client
            .post(format!(
                "{}/api/services/{}/conversation-tools/discover",
                fixture.base.trim_end_matches("/api/connections"),
                fixture.service_id
            ))
            .bearer_auth(&fixture.token)
            .send()
    };
    assert_eq!(discover().await.unwrap().status(), 403);
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='SERVICE_EDIT'",
    )
    .bind(fixture.role)
    .execute(&fixture.pool)
    .await
    .unwrap();
    let public: Value = discover()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        public["tools"],
        json!([{"source":"external","name":"lookup","enabled":false}])
    );
    assert_eq!(public["discovery_incomplete"], false);
    sqlx::query("UPDATE public.services SET mcp_config=mcp_config || $1 WHERE id=$2")
        .bind(json!({"headers":{"X-Marker":"lookup"}}))
        .bind(fixture.service_id)
        .execute(&fixture.pool)
        .await
        .unwrap();
    let guarded: Value = discover()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(guarded["tools"], json!([]));
    assert_eq!(guarded["discovery_incomplete"], true);
    server.abort();
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_services_and_connections_http_refresh_is_scoped_and_repeatable() {
    let f = fixture(crate::app::connection::routes()).await;
    let url = format!("{}/refresh-tools", f.base);
    assert_eq!(f.client.post(&url).send().await.unwrap().status(), 401);
    sqlx::query("UPDATE public.services SET rest_config=$2,mail_config='{}'::jsonb WHERE id=$1")
        .bind(f.service_id)
        .bind(json!({"base_url":"https://synthetic.example.invalid"}))
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'email_address','public@example.invalid'),($2,'email_address','foreign@example.invalid'),
               ($1,'password','private@example.invalid')")
        .bind(f.accounts[3]).bind(f.accounts[1]).execute(&f.pool).await.unwrap();
    // Local consent overrides a service-level refusal for this account alone.
    sqlx::query(
        "INSERT INTO public.service_function_state(service_id,function_name,enabled)
        VALUES ($1,'rest_request',false)",
    )
    .bind(f.service_id)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        VALUES ($1,'rest_request',true,'ask')",
    )
    .bind(f.accounts[3])
    .execute(&f.pool)
    .await
    .unwrap();
    for route in ["refresh-tools", "sync-integrated"] {
        let response: Value = f
            .client
            .post(format!("{}/{route}", f.base))
            .bearer_auth(&f.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(response["agents_scanned"], 2);
        assert_eq!(response["agents_refreshed"], 2, "{response}");
        assert_eq!(response["documents_pruned"], 0);
        assert!(
            response["documents_indexed"].as_u64().unwrap() > 0,
            "{response}"
        );
        if route == "refresh-tools" {
            assert!(response["created"].as_u64().unwrap() > 0);
            sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1")
                .bind(f.accounts[3])
                .execute(&f.pool)
                .await
                .unwrap();
            sqlx::query(
                "UPDATE public.connection_params SET param_value='blocked@example.invalid'
                WHERE connection_id=$1 AND param_name='email_address'",
            )
            .bind(f.accounts[3])
            .execute(&f.pool)
            .await
            .unwrap();
        } else {
            assert_eq!(response["created"], 0);
        }
    }
    let descriptions = sqlx::query_scalar::<_, String>(
        "DELETE FROM public.tool_search_documents WHERE name='rest_request'
         AND strpos(description,$1)>0 RETURNING description",
    )
    .bind(&f.service_code)
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert_eq!(descriptions.len(), 1);
    assert!(descriptions[0].ends_with(&format!(
        "service_code={}, account_email=public@example.invalid",
        f.service_code
    )));
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(f.role)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(
        f.client
            .post(url)
            .bearer_auth(&f.token)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let untouched = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.connections WHERE agent_id=ANY($1)",
    )
    .bind(vec![f.agents[1], f.agents[2]])
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(untouched, 2);
    sqlx::query("DELETE FROM public.connections WHERE agent_id=ANY($1) AND NOT(id=ANY($2))")
        .bind(&f.agents)
        .bind(&f.accounts)
        .execute(&f.pool)
        .await
        .unwrap();
    f.close().await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_personal_workspace_accounts_are_private_and_redacted() {
    let f = fixture(crate::app::connection::routes()).await;
    sqlx::query("UPDATE services SET can_disable=true WHERE id=$1")
        .bind(f.service_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let create = |body: Value| {
        f.client
            .post(&f.base)
            .bearer_auth(&f.token)
            .json(&body)
            .send()
    };
    for body in [
        json!({"service_id":f.service_id}),
        json!({"service_id":f.service_id,"user_id":f.owner,"agent_id":f.agents[0]}),
    ] {
        assert_eq!(create(body).await.unwrap().status(), 422);
    }
    assert_eq!(
        create(json!({"service_id":f.service_id,"user_id":f.other}))
            .await
            .unwrap()
            .status(),
        403
    );
    let account: Value = create(json!({"service_id":f.service_id,"user_id":f.owner,
        "params":{"host":"local.example.invalid","password":"synthetic-secret"}}))
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    let id = account["id"].as_i64().unwrap() as i32;
    let url = format!("{}/personal", f.base);
    let get = || f.client.get(&url).bearer_auth(&f.token).send();
    let page: Value = get().await.unwrap().json().await.unwrap();
    assert_eq!(page[0]["id"], id);
    assert_eq!(page[0]["params"]["password"], Value::Null);
    assert_eq!(page[0]["configured_params"], json!(["password"]));
    assert_eq!(
        f.client
            .get(format!("{}/{id}", f.base))
            .bearer_auth(&f.token)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let path = format!("{url}/{id}");
    let disable = || {
        f.client
            .patch(&path)
            .bearer_auth(&f.token)
            .json(&json!({"active":false}))
            .send()
    };
    assert_eq!(disable().await.unwrap().status(), 204);
    sqlx::query("UPDATE connections SET user_id=$2 WHERE id=$1")
        .bind(id)
        .bind(f.other)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(disable().await.unwrap().status(), 404);
    assert_eq!(
        get().await.unwrap().json::<Value>().await.unwrap(),
        json!([])
    );
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(id)
        .execute(&f.pool)
        .await
        .unwrap();
    f.close().await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_personal_workspace_team_revocation_and_private_appointments() {
    let f = fixture(crate::workspace_fixtures::routes()).await;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code IN ('CONTACT_EDIT','CALENDAR_EDIT')")
        .bind(f.role).execute(&f.pool).await.unwrap();
    let api = f.base.trim_end_matches("/connections");
    let recipient: String = sqlx::query_scalar("SELECT email FROM users WHERE id=$1")
        .bind(f.other)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    let key =
        Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap();
    let signature = params::auth_key(&f.pool, &key).await.unwrap();
    let other=encode(&Header::default(),&json!({"sub":recipient,"user_id":f.other,"role_id":f.role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(signature.as_bytes()).expect("valid test signing key")).unwrap();
    let get = |url: &str, token: &str| f.client.get(url).bearer_auth(token).send();
    let calendar: Value = get(&format!("{api}/calendars/personal"), &f.token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let feed = calendar[0]["id"].as_i64().unwrap() as i32;
    let connection = calendar[0]["connection_id"].as_i64().unwrap() as i32;
    let events = format!("{api}/calendars/{feed}/events");
    let receipt:Value=f.client.post(&events).bearer_auth(&f.token).json(&json!({
        "summary":"Personal appointment","start":"2030-01-07T09:00:00Z","end":"2030-01-07T10:00:00Z"
    })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let event = receipt["event_id"].as_str().unwrap();
    let detail = format!("{events}/{event}");
    assert_eq!(get(&detail, &other).await.unwrap().status(), 404);
    let book: Value = get(&format!("{api}/address-books/personal"), &f.token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let account = book["connection_id"].as_i64().unwrap() as i32;
    let contacts = format!("{api}/address-books/{account}/contacts");
    let person = json!({"display_name":"Synthetic contact","coordinates":{"phone_numbers":[{"number":"+12025550144"}]}});
    let row: Value = f
        .client
        .post(&contacts)
        .bearer_auth(&f.token)
        .json(&person)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let item = format!("{contacts}/{}", row["id"].as_str().unwrap());
    assert_eq!(get(&item, &other).await.unwrap().status(), 404);
    let team: i32 = sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES($1) RETURNING id")
        .bind(format!("Synthetic {}", Uuid::new_v4()))
        .fetch_one(&f.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_users(team_id,user_id) VALUES($1,$2)")
        .bind(team)
        .bind(f.other)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_teams(team_id,agent_id) VALUES($1,$2)")
        .bind(team)
        .bind(f.agents[0])
        .execute(&f.pool)
        .await
        .unwrap();
    let rule = json!({"level":"groups","can_write":false,"grants":[{"kind":"team","id":team,"can_write":false}],"expected_lock_version":1});
    for url in [
        format!(
            "{}/{account}/sharing?kind=address_book&locator={account}",
            f.base
        ),
        format!(
            "{}/{connection}/sharing?kind=calendar_event&locator={event}",
            f.base
        ),
    ] {
        let share = || f.client.put(&url).bearer_auth(&f.token).json(&rule).send();
        assert_eq!(share().await.unwrap().status(), 200);
        assert_eq!(share().await.unwrap().status(), 409);
    }
    assert_eq!(get(&item, &other).await.unwrap().status(), 200);
    assert_eq!(get(&detail, &other).await.unwrap().status(), 200);
    assert_eq!(
        f.client
            .post(&contacts)
            .bearer_auth(&other)
            .json(&person)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let agent_book: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='contact' RETURNING id",
    )
    .bind(f.agents[0])
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let agent_read = || crate::workspace_fixtures::read_contact(
        &f.pool, f.agents[0], json!({"address_book_connection_id":account,"contact_id":row["id"]}),
    );
    assert_eq!(agent_read().await.ok().unwrap(), row);
    let direct = format!(
        "{}/{account}/sharing?kind=contact&locator={}",
        f.base,
        row["id"].as_str().unwrap()
    );
    let grant = |version, grants: Value| {
        f.client
            .put(&direct)
            .bearer_auth(&f.token)
            .json(&json!({"level":"private","grants":grants,"expected_lock_version":version}))
            .send()
    };
    let edit = |revision| {
        f.client
            .put(&item)
            .bearer_auth(&other)
            .json(&json!({"display_name":"Edited","expected_revision":revision}))
            .send()
    };
    assert_eq!(edit(1).await.unwrap().status(), 404);
    grant(1, json!([{"kind":"user","id":f.other,"can_write":true}]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(edit(1).await.unwrap().status(), 200);
    assert_eq!(edit(1).await.unwrap().status(), 409);
    assert_eq!(agent_read().await.ok().unwrap()["display_name"], "Edited");
    grant(2, json!([]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(edit(2).await.unwrap().status(), 404);
    assert_eq!(get(&item, &other).await.unwrap().status(), 200);
    let grants: Value = get(&format!("{}/shared?kind=calendar_event", f.base), &other)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(grants[0]["calendar_id"], feed);
    assert_eq!(grants[0]["locator"], event);
    let count = || {
        sqlx::query_scalar::<_,i64>("SELECT count(*) FROM share_effective_access e JOIN connection_resource_shares r USING(share_id) WHERE e.agent_id=$1 AND r.connection_id=ANY($2)")
        .bind(f.agents[0]).bind(vec![account,connection]).fetch_one(&f.pool)
    };
    assert_eq!(count().await.unwrap(), 2);
    sqlx::query("DELETE FROM team_users WHERE team_id=$1")
        .bind(team)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(get(&item, &other).await.unwrap().status(), 404);
    assert_eq!(get(&detail, &other).await.unwrap().status(), 404);
    assert_eq!(count().await.unwrap(), 2);
    sqlx::query("DELETE FROM agent_teams WHERE team_id=$1")
        .bind(team)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(count().await.unwrap(), 0);
    assert!(agent_read().await.is_err());
    f.client
        .delete(&detail)
        .bearer_auth(&f.token)
        .json(&json!({"expected_revision":1}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM connection_resource_shares
        WHERE connection_id=$1 AND resource_kind='calendar_event' AND locator=$2"
        )
        .bind(connection)
        .bind(event)
        .fetch_one(&f.pool)
        .await
        .unwrap(),
        0
    );
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(agent_book)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM agent_groups WHERE id=$1")
        .bind(team)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM share_configs WHERE id IN (SELECT share_id FROM connection_resource_shares WHERE connection_id=ANY($1))")
        .bind(vec![connection,account]).execute(&f.pool).await.unwrap();
    sqlx::query("DELETE FROM address_book_contacts WHERE connection_id=$1")
        .bind(account)
        .execute(&f.pool)
        .await
        .unwrap();
    for table in [
        "calendar_event_revisions",
        "calendar_occurrences",
        "calendar_projection_windows",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table} WHERE event_id=$1")))
            .bind(Uuid::parse_str(event).unwrap())
            .execute(&f.pool)
            .await
            .unwrap();
    }
    sqlx::query("DELETE FROM calendar_events WHERE calendar_id=$1")
        .bind(feed)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM calendar_feeds WHERE id=$1")
        .bind(feed)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM connections WHERE id=ANY($1)")
        .bind(vec![connection, account])
        .execute(&f.pool)
        .await
        .unwrap();
    f.close().await;
}

#[tokio::test]
#[ignore = "requires an isolated disposable rust_test PostgreSQL database"]
async fn postgres_personal_workspace_upgrade_preserves_agent_accounts() {
    use crate::core::{settings::Settings};
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.database.name, "rust_test");
    assert_eq!(settings.database.host, "postgres");
    assert_eq!(settings.database.user, "rust_test");
    assert_eq!(
        std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap(),
        "postgres://rust_test:synthetic%40rust%3Atest%2Fonly@postgres:5432/rust_test"
    );
    let f = fixture(crate::app::connection::routes()).await;
    // A single filtered case can run in a different container from the seed CLI.
    // Reproduce its empty synthetic fixture volume, never replace an existing marker.
    if let Some(path) = std::env::var_os("GALARIS_FILE_ROOT") {
        let root = std::path::PathBuf::from(path);
        assert_eq!(
            root,
            std::path::Path::new("/build/scratch/galaris-file-fixtures")
        );
        if !root.join(".store-uuid").exists() {
            let store: Uuid = sqlx::query_scalar("SELECT id FROM file_stores WHERE code='disk'")
                .fetch_one(&f.pool)
                .await
                .unwrap();
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
        }
    }
    let id = f.accounts[3];
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value) VALUES($1,'host','historical.example.invalid')")
        .bind(id).execute(&f.pool).await.unwrap();
    // Reconstruct the historical owner and sharing constraints in the disposable test copy.
    sqlx::raw_sql(
        "BEGIN;
        DROP VIEW share_sources;
        DROP TABLE connection_resource_shares;
        DROP TABLE address_book_contacts;
        DROP TABLE mail_personal_submissions;
        ALTER TABLE connections DROP COLUMN user_id, ALTER COLUMN agent_id SET NOT NULL;
        ALTER TABLE services DROP COLUMN carddav_config;
        ALTER TABLE share_configs DROP CONSTRAINT ck_share_configs_kind;
        ALTER TABLE share_configs ADD CONSTRAINT ck_share_configs_kind
            CHECK(resource_kind IN ('document','dataset','process','project_task','project'));
        COMMIT;",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    for pass in 0..2 {
        let result = Box::pin(crate::modules::database::synchronize(&f.pool, &settings, "test", false))
            .await
            .unwrap();
        assert_eq!(result.verdict, "converged", "{:?}", result.issues);
        if pass == 1 {
            assert!(!result.schema_changed);
        }
        let before=sqlx::query_as::<_,(i32,Option<i32>,String)>("SELECT agent_id,user_id,param_value
            FROM connections c JOIN connection_params p ON c.id=p.connection_id WHERE c.id=$1 AND p.param_name='host'")
            .bind(id).fetch_one(&f.pool).await.unwrap();
        assert_eq!(
            before,
            (f.agents[3], None, "historical.example.invalid".into())
        );
        let mut tx = f.pool.begin().await.unwrap();
        let personal: i32 = sqlx::query_scalar(
            "INSERT INTO connections(service_id,user_id,active) VALUES($1,$2,true) RETURNING id",
        )
        .bind(f.service_id)
        .bind(f.owner)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let policy = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO share_configs(id,resource_kind,created_by) VALUES($1,'mail_folder',$2)",
        )
        .bind(policy)
        .bind(f.owner)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO connection_resource_shares(share_id,connection_id,resource_kind,locator)
                    VALUES($1,$2,'mail_folder','INBOX')",
        )
        .bind(policy)
        .bind(personal)
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i32>(
                "SELECT user_id FROM share_effective_access WHERE share_id=$1 AND can_write"
            )
            .bind(policy)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
            f.owner
        );
        let invalid = sqlx::query("UPDATE connections SET agent_id=$1 WHERE id=$2")
            .bind(f.agents[0])
            .bind(personal)
            .execute(&mut *tx)
            .await
            .unwrap_err();
        assert_eq!(
            invalid.as_database_error().and_then(|e| e.constraint()),
            Some("ck_connection_owner")
        );
        tx.rollback().await.unwrap();
    }
    // DbAdmin also provisions system connections for the synthetic agents.
    // The isolated test runner discards the whole migrated database, including
    // these extra dependants, once all connections to the clone are closed.
    f.server.abort();
    f.pool.close().await;
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_personal_workspace_user_management_follows_current_grants() {
    let f = fixture(crate::app::connection::routes()).await;
    sqlx::query("UPDATE services SET can_disable=true WHERE id=$1")
        .bind(f.service_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let get = |path: &str| {
        f.client
            .get(format!("{}/{path}", f.base))
            .bearer_auth(&f.token)
            .send()
    };
    let create = || {
        f.client
            .post(&f.base)
            .bearer_auth(&f.token)
            .json(&json!({"service_id":f.service_id,"user_id":f.other,
                "params":{"host":"team.example.invalid","password":"synthetic-only"}}))
            .send()
    };
    let users = || async {
        get("user-options").await.unwrap().error_for_status().unwrap()
            .json::<Vec<Value>>().await.unwrap()
    };
    let managed = || async {
        get("personal?managed=true").await.unwrap().error_for_status().unwrap()
            .json::<Vec<Value>>().await.unwrap()
    };
    let team: i32 = sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES($1) RETURNING id")
        .bind(format!("Owners-{}", Uuid::new_v4()))
        .fetch_one(&f.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_users(team_id,user_id) VALUES($1,$2),($1,$3)")
        .bind(team)
        .bind(f.owner)
        .bind(f.other)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(users().await.len(), 1);
    assert_eq!(create().await.unwrap().status(), 403);
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='CONNECTION_MANAGE_TEAM'")
        .bind(f.role).execute(&f.pool).await.unwrap();
    assert!(users().await.iter().any(|u| u["id"] == f.other));
    let created: Value = create().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let id = created["id"].as_i64().unwrap();
    let path = format!("{}/personal/{id}", f.base);
    let update = || f.client.patch(&path).bearer_auth(&f.token)
        .json(&json!({"active":false})).send();
    let delete = || f.client.delete(&path).bearer_auth(&f.token).send();
    let rows = managed().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["user_id"], f.other);
    assert_eq!(rows[0]["params"]["password"], Value::Null);
    assert_eq!(rows[0]["configured_params"], json!(["password"]));
    assert_eq!(get("personal").await.unwrap().json::<Value>().await.unwrap(), json!([]));
    assert_eq!(update().await.unwrap().status(), 204);

    sqlx::query("UPDATE agent_groups SET deleted_at=now() WHERE id=$1")
        .bind(team).execute(&f.pool).await.unwrap();
    assert_eq!(users().await.len(), 1);
    assert!(managed().await.is_empty());
    assert_eq!(create().await.unwrap().status(), 403);
    assert_eq!(update().await.unwrap().status(), 404);
    assert_eq!(delete().await.unwrap().status(), 404);

    sqlx::query("UPDATE agent_groups SET deleted_at=NULL WHERE id=$1")
        .bind(team).execute(&f.pool).await.unwrap();
    sqlx::query("DELETE FROM team_users WHERE team_id=$1 AND user_id=$2")
        .bind(team).bind(f.owner).execute(&f.pool).await.unwrap();
    assert!(managed().await.is_empty());
    assert_eq!(update().await.unwrap().status(), 404);
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code='CONNECTION_MANAGE_ALL'")
        .bind(f.role).execute(&f.pool).await.unwrap();
    assert!(users().await.iter().any(|u| u["id"] == f.other));
    assert_eq!(managed().await[0]["id"], id);
    assert_eq!(delete().await.unwrap().status(), 204);
    let admin_grants: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM role_privileges rp JOIN roles r ON r.id=rp.role_id
         JOIN privileges p ON p.id=rp.privilege_id WHERE r.code='admin'
         AND p.code IN ('CONNECTION_EDIT','CONNECTION_MANAGE_TEAM','CONNECTION_MANAGE_ALL')",
    ).fetch_one(&f.pool).await.unwrap();
    assert_eq!(admin_grants, 3);
    sqlx::query("DELETE FROM agent_groups WHERE id=$1")
        .bind(team).execute(&f.pool).await.unwrap();
    f.close().await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_service_signal_only_committed_availability_changes() {
    use crate::app::connection::{AVAILABILITY_CHANGED, ensure_personal};
    let f = fixture(crate::app::connection::routes()).await;
    let mut listener = sqlx::postgres::PgListener::connect_with(&f.pool).await.unwrap();
    listener.listen(AVAILABILITY_CHANGED).await.unwrap();
    let mut tx = f.pool.begin().await.unwrap();
    let (id, _) = ensure_personal(&mut tx, f.owner, "calendar").await.unwrap();
    tx.commit().await.unwrap();

    for (before, active, rollback) in [
        (true, true, false), (true, false, true), (true, false, false),
    ] {
        let mut tx = f.pool.begin().await.unwrap();
        management_write::update_personal(&mut tx, id, before, Some(active), false).await.unwrap();
        if rollback {
            tx.rollback().await.unwrap();
        } else {
            tx.commit().await.unwrap();
        }
    }
    let mut tx = f.pool.begin().await.unwrap();
    assert_eq!(ensure_personal(&mut tx, f.owner, "calendar").await.unwrap(), (id, true));
    tx.commit().await.unwrap();
    sqlx::query("DELETE FROM public.connections WHERE id=$1").bind(id).execute(&f.pool).await.unwrap();
    sqlx::query("SELECT pg_notify($1,'done')").bind(AVAILABILITY_CHANGED).execute(&f.pool).await.unwrap();
    let mut changes = Vec::new();
    loop {
        let notice = listener.recv().await.unwrap();
        if notice.payload() == "done" { break; }
        changes.push(serde_json::from_str::<(i32, bool)>(notice.payload()).unwrap());
    }
    f.close().await;
    assert_eq!(changes, [(id, false), (id, true)]);
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_service_signal_denies_only_pending_requests_for_the_lost_connection() {
    let f = fixture(crate::app::connection::routes()).await;
    let mut tx = f.pool.begin().await.unwrap();
    let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    for (index, id) in ids.iter().enumerate() {
        let account = if index == 3 { 1 } else { 3 };
        sqlx::query(
            "INSERT INTO public.service_action_authorizations
             (id,operation_key,agent_id,approver_user_id,service_id,connection_id,
              source,capability_kind,capability_name,runtime,context_key,fingerprint,
              configuration_fingerprint,policy_source,mode,status,policy_version,
              preview,encrypted_arguments,notification_due_at)
             VALUES ($1,$2,$3,$4,$5,$6,'mcp','tool','test','internal','test','test',
                     'test','connection','ask',$7,1,'test','synthetic',now())",
        )
        .bind(id).bind(id.to_string()).bind(f.agents[account])
        .bind(if account == 1 { f.other } else { f.owner })
        .bind(f.service_id).bind(f.accounts[account])
        .bind(if index == 2 { "approved" } else { "pending" })
        .execute(&mut *tx).await.unwrap();
    }
    let prompt = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_interactions(id,reference,kind,agent_id,user_id,title,metadata,options)
         VALUES($1,$2,'tool_action_authorization',$3,$4,'Synthetic permission',$5,
                '[{\"id\":\"deny\",\"label\":\"Deny\"}]')",
    ).bind(prompt).bind(&prompt.simple().to_string()[..12]).bind(f.agents[3])
        .bind(format!("user:{}", f.owner))
        .bind(json!({"authorization_request_id":ids[0],"idempotency_key":format!("authorization:{}", ids[0])}))
        .execute(&mut *tx).await.unwrap();
    let id = f.accounts[3];
    let mut attempt = sqlx::Acquire::begin(&mut tx).await.unwrap();
    management_write::update_personal(&mut attempt, id, true, Some(false), false).await.unwrap();
    attempt.rollback().await.unwrap();
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM service_action_authorizations WHERE id=ANY($1) AND status='pending'",
    ).bind(&ids[..]).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(pending, 3);
    management_write::update_personal(&mut tx, id, true, Some(false), false).await.unwrap();
    management_write::update_personal(&mut tx, id, false, Some(true), false).await.unwrap();
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT status, coalesce(decision_source='connection_off' AND decided_at IS NOT NULL
            AND finished_at IS NOT NULL AND wake_due_at IS NOT NULL
            AND notification_due_at IS NULL AND encrypted_arguments IS NULL,false)
         FROM service_action_authorizations WHERE id=ANY($1) ORDER BY array_position($1,id)",
    ).bind(&ids[..]).fetch_all(&mut *tx).await.unwrap();
    assert_eq!(rows, [("denied".into(), true), ("denied".into(), true),
                      ("approved".into(), false), ("pending".into(), false)]);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT status='RESOLVED' AND resolution->>'option_id'='deny'
                AND resolution->'connection_unavailable'='true'::jsonb
         FROM messenger_interactions WHERE id=$1",
    ).bind(prompt).fetch_one(&mut *tx).await.unwrap());
    management_write::Owner::Agent(f.agents[1]).remove(&mut tx, f.accounts[1]).await.unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT status='denied' AND connection_id IS NULL FROM service_action_authorizations WHERE id=$1",
    ).bind(ids[3]).fetch_one(&mut *tx).await.unwrap());
    tx.rollback().await.unwrap();
    f.close().await;
}
