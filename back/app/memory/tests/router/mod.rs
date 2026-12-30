use std::sync::Arc;

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::json;
use sqlx::PgConnection;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::core::{
    database,
    params::{self, crypto::Encryption},
    settings::Settings,
};

mod browse;
mod calendar_browse;
mod chat_media_sources;
mod chronology;
mod dream_chat_document_sources;
mod dream_sources;
mod filter_options;
mod hybrid;
mod library_state;
mod media_sources;
mod source_projections;

pub(in crate::app::memory) async fn bind_chat_catalogue(
    db: &mut PgConnection,
    agent: i32,
    node: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    sqlx::query(
        "UPDATE public.params SET value='[\"internal\"]' WHERE name='MESSENGER_ENABLED_CHANNELS'",
    )
    .execute(&mut *db)
    .await?;
    let service = sqlx::query_scalar("SELECT id FROM public.services WHERE code='chat'")
        .fetch_one(&mut *db)
        .await?;
    let file = chat_media_sources::seed_chat_file(db, service, agent).await?;
    chat_media_sources::bind_catalogue(db, node, file.connection, &file.uri()).await?;
    Ok(file.message)
}

#[test]
fn exact_recall_does_not_intercept_federated_or_filtered_requests() {
    let id = Uuid::new_v4();
    let uri = format!("memory://{id}");
    for (fields, accepts) in [
        (json!({"query":uri,"node_kinds":["memory"]}), true),
        (json!({"query":id,"node_kinds":["memory"]}), true),
        (json!({"query":uri,"exclude_source_managed":true}), true),
        (json!({"query":uri}), false),
        (
            json!({"query":uri,"node_kinds":["memory","document"]}),
            false,
        ),
        (
            json!({"query":uri,"node_kinds":["memory"],"strict_contact_scope":true}),
            false,
        ),
        (
            json!({"query":format!("{uri}/revisions/2"),"node_kinds":["memory"]}),
            false,
        ),
    ] {
        let mut fields = fields.as_object().unwrap().clone();
        fields.insert("agent_id".to_owned(), json!(1));
        let request: SearchRequest = serde_json::from_value(Value::Object(fields)).unwrap();
        assert_eq!(request.identity(), accepts.then_some(id));
    }
}

pub(in crate::app::memory) async fn seed_agent(
    db: &mut PgConnection,
) -> Result<(i32, i32, String), sqlx::Error> {
    let nonce = Uuid::new_v4().simple().to_string();
    let email = format!("recall-{nonce}@example.invalid");
    let (agent, owner) = sqlx::query_as(
        "WITH owner AS (
           INSERT INTO public.users (email, hashed_password, is_active)
           VALUES ($1, 'synthetic', true) RETURNING id
         ), title AS (
           INSERT INTO public.titles (label, gender) VALUES ('Fixture', 'N') RETURNING id
         )
         INSERT INTO public.agents (code, user_id, title_id, first_name, last_name)
         SELECT $2, owner.id, title.id, 'Fixture', 'Recall' FROM owner CROSS JOIN title
         RETURNING id, user_id",
    )
    .bind(&email)
    .bind(format!("recall-{nonce}"))
    .fetch_one(db)
    .await?;
    Ok((agent, owner, email))
}

async fn seed_memory(db: &mut PgConnection, agent: i32) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items
           (id, owner_agent_id, resource_id, revision, title, search_text, content_hash)
         VALUES ($1, $2, $3, 4, 'Carnet synthétique', 'Observation confirmée', repeat('0', 64))",
    )
    .bind(id)
    .bind(agent)
    .bind(id.to_string())
    .execute(db)
    .await?;
    Ok(id)
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_recall_http_enforces_privileges_and_current_agent_scope()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (other_agent, _, _) = seed_agent(&mut tx).await?;
    let note = seed_memory(&mut tx, agent).await?;
    let other_note = seed_memory(&mut tx, other_agent).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("memory-{}", Uuid::new_v4().simple()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1, $2, true)",
    )
    .bind(owner)
    .bind(role)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1, id FROM public.privileges WHERE code = 'MEMORY_ACCESS'",
    )
    .bind(role)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_sources (id, item_id, source_kind, source_ref)
         VALUES ($1, $2, 'synthetic', 'synthetic:observation')",
    )
    .bind(Uuid::new_v4())
    .bind(note)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption =
        Arc::new(Encryption::from_master_key(Some(&master), false).expect("valid synthetic key"));
    let key = params::auth_key(&pool, &encryption).await?;
    let bearer = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":owner,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/memory/search", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server =
        tokio::spawn(async move { axum::serve(listener, routes().with_state(state)).await });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let send = |body: Value| {
        client
            .post(&endpoint)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let uri = format!("memory://{note}");
    let payload = json!({"agent_id":agent,"query":uri,"node_kinds":["memory"]});
    assert_eq!(
        send(payload.clone()).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let response = send(payload.clone()).bearer_auth(&bearer).send().await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&response.bytes().await?)?,
        json!([{
            "id":note,"title":"Carnet synthétique","excerpt":"Observation confirmée",
            "node_kind":"memory","source_refs":["synthetic:observation"],"uri":uri,"revision":4,
            "chronology":{"source_date":null,"source_date_origin":null,"covered_year":null,
                          "mentioned_year":null,"event_date":null},
            "contact_match":false,
        }])
    );
    assert_eq!(
        send(json!({"agent_id":other_agent,"query":uri,"node_kinds":["memory"]}))
            .bearer_auth(&bearer)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND,
    );
    let read = |body: Value| async {
        send(body)
            .bearer_auth(&bearer)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    let ranked =
        read(json!({"agent_id":agent,"query":"observation","node_kinds":["memory"]})).await?;
    assert_eq!(ranked.as_array().unwrap().len(), 1);
    assert_eq!(ranked[0]["id"], json!(note));
    assert_eq!(ranked[0]["source_refs"], json!(["synthetic:observation"]));
    assert!(ranked[0].get("score").is_none());
    assert!(ranked[0].get("metadata").is_none());
    assert_eq!(read(json!({"agent_id":agent,"query":format!("memory://{other_note}"),"node_kinds":["memory"]})).await?,json!([]));
    assert_eq!(read(json!({"agent_id":agent,"query":"observation","keyword":"unrelated","exclude_source_managed":true})).await?,json!([]));
    let large_page = read(json!({"agent_id":agent,"query":"observation","node_kinds":["memory"],"limit":501})).await?;
    assert_eq!(large_page[0]["id"], json!(note));
    for fields in [
        json!({"agent_id":agent,"target_at":"2026-03-24T11:30:00"}),
        json!({"agent_id":agent,"limit":0}),
        json!({"agent_id":agent,"hybrid":false}),
    ] {
        assert_eq!(
            send(fields).bearer_auth(&bearer).send().await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    let effects: (i32, bool, i64, i64) = sqlx::query_as(
        "SELECT access_count, last_accessed_at IS NOT NULL,
                (SELECT count(*) FROM public.memory_usages WHERE item_id = $1),
                (SELECT count(*) FROM public.memory_automation_jobs WHERE payload->>'item_id' = $1::uuid::text)
         FROM public.memory_items WHERE id = $1",
    )
    .bind(note)
    .fetch_one(&pool)
    .await?;
    assert_eq!(effects, (0, false, 0, 0));

    sqlx::query("UPDATE public.memory_sources SET metadata = '{\"evidence_validator\":\"synthetic\"}' WHERE item_id = $1")
        .bind(note)
        .execute(&pool)
        .await?;
    assert_eq!(read(payload.clone()).await?, json!([]));
    assert_eq!(
        read(json!({"agent_id":agent,"query":"observation","node_kinds":["memory"]})).await?,
        json!([])
    );
    sqlx::query("DELETE FROM public.memory_sources WHERE item_id = $1")
        .bind(note)
        .execute(&pool)
        .await?;
    let mut tx = pool.begin().await?;
    let contact = seed_memory(&mut tx, agent).await?;
    sqlx::query(
        "UPDATE public.memory_items SET source_managed=true, read_only=true,
                 managed_source_kind='messenger_contact', managed_source_ref=id::text WHERE id = $1",
    )
    .bind(contact)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_contact_items
           (id, owner_agent_id, contact_item_id, item_id, source_kind, source_ref)
         VALUES ($1, $2, $3, $4, 'synthetic', 'synthetic:dialogue')",
    )
    .bind(Uuid::new_v4())
    .bind(agent)
    .bind(contact)
    .bind(note)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut scoped = payload.clone();
    scoped["strict_contact_scope"] = json!(true);
    scoped["contact_item_id"] = json!(Uuid::new_v4());
    assert_eq!(read(scoped.clone()).await?, json!([]));
    scoped["contact_item_id"] = json!(contact);
    assert_eq!(read(scoped).await?[0]["id"], json!(note));
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM public.memory_contact_items WHERE item_id = $1")
        .bind(note)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.memory_items SET revision=5, search_text='Observation corrigée' WHERE id = $1")
        .bind(note)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let response = send(payload.clone()).bearer_auth(&bearer).send().await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = serde_json::from_slice::<Value>(&response.bytes().await?)?;
    assert_eq!(body[0]["revision"], 5);
    assert_eq!(body[0]["excerpt"], "Observation corrigée");

    let mut frozen = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *frozen)
        .await?;
    assert!(owned_reference(&mut frozen, agent, note).await?.is_none());
    frozen.rollback().await?;
    sqlx::query("UPDATE public.memory_items SET title='Bilan 2025', temporal='{\"year\":2026,\"month\":3,\"day\":24}' WHERE id=$1")
        .bind(note).execute(&pool).await?;
    let mut at = json!({"agent_id":agent,"query":"observation","target_at":"2026-03-24T11:30Z",
        "node_kinds":["memory"],"exclude_source_managed":true});
    let dated = read(at.clone()).await?;
    assert_eq!(dated[0]["id"], json!(note));
    assert_eq!(dated[0]["chronology"]["covered_year"], 2025);
    assert_eq!(dated[0]["chronology"]["event_date"], "2026-03-24");
    at["query"] = json!("unrelated");
    assert_eq!(read(at.clone()).await?, json!([]));
    at["query"] = json!("observation");
    at["target_at"] = json!("2026-03-25T11:30Z");
    assert_eq!(read(at).await?, json!([]));
    sqlx::query("UPDATE public.memory_items SET valid_until = statement_timestamp() WHERE id = $1")
        .bind(note)
        .execute(&pool)
        .await?;
    assert_eq!(read(payload.clone()).await?, json!([]));

    sqlx::query(
        "UPDATE public.assignments SET deleted_at = now() WHERE user_id = $1 AND role_id = $2",
    )
    .bind(owner)
    .bind(role)
    .execute(&pool)
    .await?;
    assert_eq!(
        send(payload).bearer_auth(&bearer).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
    Ok(())
}
