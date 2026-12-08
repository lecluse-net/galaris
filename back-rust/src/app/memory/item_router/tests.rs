use std::sync::Arc;

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use reqwest::{Client, Method, Response};
use serde_json::Value;
use sqlx::PgConnection;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{
    app::memory::router::tests::seed_agent,
    core::{
        database,
        params::{self, crypto::Encryption},
        settings::Settings,
    },
};

async fn role(
    db: &mut PgConnection,
    owner: i32,
    privilege: &str,
    default: bool,
) -> Result<i32, sqlx::Error> {
    let role = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("lifecycle-{}", Uuid::new_v4().simple()))
        .fetch_one(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code=$2",
    )
    .bind(role)
    .bind(privilege)
    .execute(&mut *db)
    .await?;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,$3)")
        .bind(owner)
        .bind(role)
        .bind(default)
        .execute(db)
        .await?;
    Ok(role)
}

async fn unpack(
    response: Response,
    expected: StatusCode,
) -> Result<Value, Box<dyn std::error::Error>> {
    let status = response.status();
    let bytes = response.bytes().await?;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

#[test]
fn paragraph_subset_checks_visible_content_and_does_not_flatten_unported_input() {
    let build = |text| Payload {
        text: Some(text),
        base64: None,
    };
    let draft = prepare(
        build("<p>Le groupe préfère le thé.</p><p>Un retour<br>est prévu.</p>".into()),
        Some("text/html"),
        None,
        Some(vec![" Plan ".into(), "plan".into()]),
    )
    .unwrap();
    assert_eq!(
        draft.visible,
        "Le groupe préfère le thé.\nUn retour\nest prévu."
    );
    assert_eq!(draft.keywords, Some(vec!["Plan".into()]));
    for html in [
        "<p>Début <strong>fin</strong></p>",
        "<p>Adresse : lieu synthétique</p>",
        "<p>Telegram : identifiant-synthétique</p>",
        "<p>Voir t.me/identifiant_synthetique</p>",
        "<p>fiche@example.invalid</p>",
        "<p>Token: Synthetic Only</p>",
    ] {
        assert!(prepare(build(html.into()), Some("text/html"), None, None).is_err());
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_lifecycle_preserves_receipts_scope_and_historical_content()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (foreign, _, _) = seed_agent(&mut tx).await?;
    let editor = role(&mut tx, owner, "MEMORY_EDIT", true).await?;
    let reader = role(&mut tx, owner, "MEMORY_ACCESS", false).await?;
    tx.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption =
        Arc::new(Encryption::from_master_key(Some(&master), false).expect("valid synthetic key"));
    let key = params::auth_key(&pool, &encryption).await?;
    let token = |role| {
        encode(
            &Header::default(),
            &json!({"sub":email,"user_id":owner,"role_id":role,"exp":Utc::now().timestamp()+120}),
            &EncodingKey::from_secret(key.as_bytes()),
        )
    };
    let edit_token = token(editor)?;
    let read_token = token(reader)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let endpoint = format!("{origin}/api/memory/items");
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder().no_proxy().build()?;
    let send = |method, url: &str, bearer: &str, payload: &Value, profile: bool| {
        let request = client
            .request(method, url)
            .bearer_auth(bearer)
            .header("content-type", "application/json")
            .body(payload.to_string());
        if profile {
            request.header("x-editorial-profile-version", "1")
        } else {
            request
        }
    };
    let old_text = "<p>Le groupe préfère le thé.</p>";
    let new_text = "<p>Le groupe préfère le café.</p>";
    let input = json!({"owner_agent_id":agent,"media_type":"text/html","node_kind":"memory",
                       "temporal":null,"keywords":["Plan","plan"],"payload":{"text":old_text}});
    assert_eq!(
        send(Method::POST, &endpoint, &edit_token, &input, false)
            .send()
            .await?
            .status(),
        StatusCode::CONFLICT,
    );
    assert_eq!(
        send(Method::POST, &endpoint, &read_token, &input, true)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN,
    );
    let created = unpack(
        send(Method::POST, &endpoint, &edit_token, &input, true)
            .send()
            .await?,
        StatusCode::CREATED,
    )
    .await?;
    let id = Uuid::parse_str(created["id"].as_str().unwrap())?;
    assert_eq!(created["revision"], 1);
    assert_eq!(created["lock_version"], 1);
    assert_eq!(created["title"], "Le groupe préfère le thé.");
    assert_eq!(created["keywords"], json!(["Plan"]));
    let duplicate = unpack(
        send(Method::POST, &endpoint, &edit_token, &input, true)
            .send()
            .await?,
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(duplicate["id"], created["id"]);
    assert_eq!(duplicate["revision"], 1);

    let item_url = format!("{endpoint}/{id}?agent_id={agent}");
    let write_url = format!("{endpoint}/{id}?actor_agent_id={agent}");
    let read = |url: &str| client.get(url).bearer_auth(&read_token);
    let first = unpack(read(&item_url).send().await?, StatusCode::OK).await?;
    assert_eq!(first["payload"]["text"], old_text);
    assert_eq!(first["source_refs"].as_array().unwrap().len(), 2);
    assert_eq!(
        read(&format!("{endpoint}/{id}?agent_id={foreign}"))
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND,
    );

    let change = json!({"expected_revision":1,"expected_lock_version":1,
                        "payload":{"text":new_text},"temporal":null});
    assert_eq!(
        send(Method::PUT, &write_url, &read_token, &change, true)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN,
    );
    let updated = unpack(
        send(Method::PUT, &write_url, &edit_token, &change, true)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["lock_version"], 2);
    assert_eq!(updated["keywords"], json!(["Plan"]));
    assert_eq!(
        send(Method::PUT, &write_url, &edit_token, &change, true)
            .send()
            .await?
            .status(),
        StatusCode::CONFLICT,
    );
    let historical = unpack(
        read(&format!("{item_url}&revision=1")).send().await?,
        StatusCode::OK,
    )
    .await?;
    let current = unpack(read(&item_url).send().await?, StatusCode::OK).await?;
    assert_eq!(historical["payload"]["text"], old_text);
    assert_eq!(historical["content_hash"], created["content_hash"]);
    assert_eq!(current["payload"]["text"], new_text);
    let revisions = unpack(
        read(&format!(
            "{endpoint}/{id}/revisions?agent_id={agent}&limit=1&offset=1"
        ))
        .send()
        .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(revisions[0]["revision"], 2);
    assert!(revisions.get(1).is_none());
    let records: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.memory_revisions WHERE item_id=$1),
                (SELECT count(*) FROM public.memory_candidates WHERE target_item_id=$1),
                (SELECT count(*) FROM public.memory_automation_jobs
                 WHERE kind='semantic_index' AND status='pending' AND payload->>'item_id'=$1::uuid::text),
                (SELECT count(*) FROM public.memory_usages WHERE item_id=$1)",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(records, (2, 2, 2, 0));
    sqlx::query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1 AND role_id=$2")
        .bind(owner)
        .bind(reader)
        .execute(&pool)
        .await?;
    assert_eq!(
        read(&item_url).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
    Ok(())
}
