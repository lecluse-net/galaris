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
use crate::core::params::{self, crypto::Encryption};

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
            sqlx::query(&format!("DELETE FROM public.{table} WHERE id=ANY($1)"))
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
    let fixture = fixture().await;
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

    client
        .patch(format!("{base}/{}", accounts[0]))
        .bearer_auth(token)
        .json(&json!({"active":true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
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
    let fixture = fixture().await;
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

    sqlx::query("UPDATE public.services SET global_params=jsonb_set(global_params,'{host,forced}','true') WHERE id=$1")
        .bind(fixture.service_id).execute(&fixture.pool).await.unwrap();
    assert_eq!(fixture.find("host", "local.example.invalid").await, none);
    assert_eq!(
        fixture.find("host", "shared.example.invalid").await,
        json!({"agent_ids":[fixture.agents[0],fixture.agents[3]],"count":2})
    );
    fixture.close().await;
}

async fn fixture() -> Fixture {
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
        &EncodingKey::from_secret(signing_key.as_bytes()),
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
        axum::serve(listener, routes().with_state(state))
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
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
