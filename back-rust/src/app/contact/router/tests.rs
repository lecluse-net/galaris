use std::sync::Arc;

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::Value;
use sqlx::PgConnection;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::app::contact::resources;
use crate::core::{
    database,
    params::{self, crypto::Encryption},
    settings::Settings,
};

#[cfg(target_os = "linux")]
mod forget_http;

struct Fixture {
    agent: i32,
    user: i32,
    role: i32,
    email: String,
}

async fn account(db: &mut PgConnection, privilege: &str) -> Result<Fixture, sqlx::Error> {
    let nonce = Uuid::new_v4().simple().to_string();
    let email = format!("contact-{nonce}@example.invalid");
    let (agent,user) = sqlx::query_as(
        "WITH owner AS (INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ($1,'unused',true) RETURNING id), title AS (
         INSERT INTO public.titles (label,gender) VALUES ('Fixture Contact','N') RETURNING id)
         INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Test','Contact' FROM owner CROSS JOIN title RETURNING id,user_id",
    ).bind(&email).bind(format!("contact-{nonce}")).fetch_one(&mut *db).await?;
    let role = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES ($1) RETURNING id")
        .bind(format!("contact-{nonce}"))
        .fetch_one(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&mut *db)
        .await?;
    grant(db, role, privilege).await?;
    Ok(Fixture {
        agent,
        user,
        role,
        email,
    })
}

async fn grant(db: &mut PgConnection, role: i32, privilege: &str) -> Result<(), sqlx::Error> {
    let changed = sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code=$2",
    )
    .bind(role)
    .bind(privilege)
    .execute(db)
    .await?;
    assert_eq!(changed.rows_affected(), 1);
    Ok(())
}

fn token(fixture: &Fixture, key: &str) -> Result<String, jsonwebtoken::errors::Error> {
    encode(
        &Header::default(),
        &json!({"sub":fixture.email,"user_id":fixture.user,
        "role_id":fixture.role,"exp":Utc::now().timestamp()+180}),
        &EncodingKey::from_secret(key.as_bytes()),
    )
}

async fn json_body(
    response: reqwest::Response,
    status: StatusCode,
) -> Result<Value, Box<dyn std::error::Error>> {
    let actual = response.status();
    let body = response.bytes().await?;
    assert_eq!(actual, status, "{}", String::from_utf8_lossy(&body));
    Ok(serde_json::from_slice(&body)?)
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_contact_http_preserves_private_scope_coordinates_and_identity_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let editor = account(&mut db, "CONTACT_EDIT").await?;
    let reader = account(&mut db, "CONTACT_ACCESS").await?;
    let outsider = account(&mut db, "MEMORY_ACCESS").await?;
    let old_country = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='LOCALIZATION'",
    )
    .fetch_optional(&mut *db)
    .await?;
    sqlx::query("INSERT INTO public.params(name,value) VALUES ('LOCALIZATION','Lyon, France') ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .execute(&mut *db).await?;
    let (own_job, other_job) = (Uuid::new_v4(), Uuid::new_v4());
    for (job, agent) in [(own_job, editor.agent), (other_job, reader.agent)] {
        sqlx::query("INSERT INTO public.contact_discovery_jobs (id,agent_id,source_kind,source_ref,observation_key,coordinate,context)
                     VALUES ($1,$2,'synthetic','test',$3,'{\"kind\":\"email\"}'::jsonb,'{}'::jsonb)")
            .bind(job).bind(agent).bind(job.simple().to_string()).execute(&mut *db).await?;
    }
    db.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let encryption =
        Arc::new(Encryption::from_master_key(Some(&master), false).expect("synthetic key"));
    let key = params::auth_key(&pool, &encryption).await?;
    let edit_token = token(&editor, &key)?;
    let read_token = token(&reader, &key)?;
    let no_access = token(&outsider, &key)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/contacts", listener.local_addr()?);
    let app = routes().with_state(AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    let create = |body: Value| {
        client
            .post(&endpoint)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let defaults = format!("{endpoint}/defaults");
    assert_eq!(
        client.get(&defaults).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&defaults)
            .bearer_auth(&no_access)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        json_body(
            client
                .get(&defaults)
                .bearer_auth(&read_token)
                .send()
                .await?,
            StatusCode::OK
        )
        .await?,
        json!({"country":"FR"})
    );
    let requested = json!({"agent_id":editor.agent,"display_name":" Example  Contact ","email":"OUTSIDE@example.org",
        "coordinates":{"phone_numbers":[{"number":" 01 22 33 44 "},{"number":"99 88 77","country":""}],"postal_addresses":[{"city":"Lyon"}]}});
    assert_eq!(
        create(requested.clone())
            .bearer_auth(&read_token)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let mut foreign = requested.clone();
    foreign["agent_id"] = json!(reader.agent);
    assert_eq!(
        create(foreign)
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    for malformed in [
        json!({"agent_id":editor.agent,"display_name":"  "}),
        json!({"agent_id":editor.agent,"display_name":"Name","email":"invalid"}),
        json!({"agent_id":editor.agent,"display_name":"Name","coordinates":{"postal_addresses":[{"country":"FR"}]}}),
    ] {
        assert_eq!(
            create(malformed)
                .bearer_auth(&edit_token)
                .send()
                .await?
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let contact = json_body(
        create(requested.clone())
            .bearer_auth(&edit_token)
            .send()
            .await?,
        StatusCode::CREATED,
    )
    .await?;
    let id: Uuid = serde_json::from_value(contact["memory_item_id"].clone())?;
    let alias: Uuid = serde_json::from_value(contact["identities"][0]["id"].clone())?;
    assert_eq!(contact["display_name"], "Example Contact");
    assert_eq!(
        contact["identities"][0]["external_id"],
        "outside@example.org"
    );
    assert_eq!(contact["coordinates"]["phone_numbers"][0]["country"], "FR");
    assert_eq!(contact["coordinates"]["phone_numbers"][1]["country"], "");
    assert_eq!(
        contact["coordinates"]["postal_addresses"][0]["city"],
        "Lyon"
    );
    assert_eq!(
        create(requested)
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::CONFLICT
    );
    let contact_url = format!("{endpoint}/{id}");
    assert_eq!(
        client
            .get(&contact_url)
            .bearer_auth(&read_token)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(&contact_url)
            .bearer_auth(&no_access)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    grant(&mut *pool.acquire().await?, reader.role, "AGENT_MANAGE_ALL").await?;
    assert_eq!(
        json_body(
            client
                .get(&contact_url)
                .bearer_auth(&read_token)
                .send()
                .await?,
            StatusCode::OK
        )
        .await?,
        contact
    );
    let edit = |body: Value| {
        client
            .patch(&contact_url)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    assert_eq!(
        edit(json!({"display_name":"Unavailable"}))
            .bearer_auth(&read_token)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let own_page = format!("{endpoint}?agent_id={}&q=Lyon&limit=1", editor.agent);
    let result = json_body(
        client
            .get(&own_page)
            .bearer_auth(&edit_token)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(result["total"], 1);
    assert_eq!(result["items"][0], contact);
    let empty_page = json_body(
        client
            .get(format!("{own_page}&offset=20"))
            .bearer_auth(&edit_token)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(empty_page["total"], 1);
    assert_eq!(empty_page["items"], json!([]));
    assert_eq!(empty_page["has_more"], false);
    let jobs = json_body(
        client
            .get(format!("{endpoint}/discovery?agent_id={}", editor.agent))
            .bearer_auth(&edit_token)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(jobs.as_array().unwrap().len(), 1);
    assert_eq!(jobs[0]["id"], json!(own_job));
    assert_eq!(
        client
            .get(format!("{endpoint}/discovery?agent_id={}", reader.agent))
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );

    let incoming = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_contact_identities(id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,display_name)
        VALUES ($1,$2,$3,'messenger','matrix','@synthetic:example.org','Messenger')")
        .bind(incoming).bind(editor.agent).bind(id).execute(&pool).await?;
    let stale = json!({"display_name":"New Name","split_identity_ids":[alias],"expected_identity_ids":[alias]});
    assert_eq!(
        edit(stale).bearer_auth(&edit_token).send().await?.status(),
        StatusCode::CONFLICT
    );
    let split = json!({"display_name":"New Name","split_identity_ids":[alias],"expected_identity_ids":[alias,incoming]});
    let (a, b) = tokio::join!(
        edit(split.clone()).bearer_auth(&edit_token).send(),
        edit(split).bearer_auth(&edit_token).send()
    );
    let (a, b) = (a?, b?);
    assert!(
        (a.status() == StatusCode::OK && b.status() == StatusCode::CONFLICT)
            || (a.status() == StatusCode::CONFLICT && b.status() == StatusCode::OK)
    );
    let renamed = json_body(
        client
            .get(&contact_url)
            .bearer_auth(&edit_token)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(renamed["display_name"], "New Name");
    assert_eq!(renamed["identities"][0]["id"], json!(incoming));
    assert_eq!(renamed["coordinates"], contact["coordinates"]);
    let cleared = json_body(
        edit(json!({"display_name":"New Name","coordinates":{}}))
            .bearer_auth(&edit_token)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        cleared["coordinates"],
        json!({"phone_numbers":[],"postal_addresses":[]})
    );
    let detached: Uuid = sqlx::query_scalar(
        "SELECT contact_item_id FROM public.memory_contact_identities WHERE id=$1",
    )
    .bind(alias)
    .fetch_one(&pool)
    .await?;
    assert_ne!(detached, id);
    let revisions: Vec<(i32,bool)> = sqlx::query_as("SELECT revision,content IS NULL FROM public.memory_revisions WHERE item_id=$1 ORDER BY revision")
        .bind(id).fetch_all(&pool).await?;
    assert_eq!(revisions, vec![(1, true), (2, true), (3, true)]);

    let (a, b) = (pool.begin().await?, pool.begin().await?);
    let mut read = pool.acquire().await?;
    let snapshot = resources::read(&mut read, editor.agent, id)
        .await
        .map_err(|e| format!("{e:?}"))?
        .unwrap();
    let tag = snapshot["etag"].as_str().unwrap();
    assert!(
        resources::read(&mut read, reader.agent, id)
            .await
            .map_err(|e| format!("{e:?}"))?
            .is_none()
    );
    assert_eq!(
        resources::list(&mut read, editor.agent, "New Name", 501, 0)
            .await
            .map_err(|e| format!("{e:?}"))?
            .len(),
        2
    );
    let concurrent_write = |mut tx: Transaction<'static, Postgres>, name: &str| {
        let body = json!({"display_name":name}).to_string();
        let owner = editor.agent;
        async move {
            let result = resources::write(&mut tx, owner, id, body.as_bytes(), Some(tag)).await;
            if result.is_ok() {
                tx.commit().await.unwrap();
            }
            result
        }
    };
    let (a, b) = tokio::join!(
        concurrent_write(a, "Winner A"),
        concurrent_write(b, "Winner B")
    );
    assert_ne!(a.is_ok(), b.is_ok());
    let winner = a.or(b).map_err(|e| format!("{e:?}"))?;
    let mut tx = pool.begin().await?;
    assert!(
        resources::write(
            &mut tx,
            editor.agent,
            id,
            br#"{"display_name":"New","owner_agent_id":200}"#,
            winner["etag"].as_str()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;

    let note = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash)
                 VALUES ($1,$2,$3,'Synthetic sealed note',repeat('0',64))",
    )
    .bind(note)
    .bind(editor.agent)
    .bind(note.to_string())
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO public.memory_contact_items(id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
                 VALUES ($1,$2,$3,$4,'synthetic','test')")
        .bind(Uuid::new_v4()).bind(editor.agent).bind(detached).bind(note).execute(&pool).await?;
    sqlx::query("UPDATE public.contact_discovery_jobs SET contact_item_id=$1 WHERE id=$2")
        .bind(detached)
        .bind(own_job)
        .execute(&pool)
        .await?;
    let merged = json_body(
        client
            .post(format!("{endpoint}/{detached}/merge"))
            .header("content-type", "application/json")
            .body(json!({"target_contact_item_id":id}).to_string())
            .bearer_auth(&edit_token)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(merged["contact"]["memory_item_id"], json!(id));
    assert_eq!(merged["contact"]["display_name"], winner["display_name"]);
    assert_eq!(merged["contact"]["identities"].as_array().unwrap().len(), 2);
    assert_eq!(merged["contact"]["linked_memory_count"], 1);
    assert_eq!(merged["rewired"]["memories"], 1);
    let current_job_contact: Option<Uuid> =
        sqlx::query_scalar("SELECT contact_item_id FROM public.contact_discovery_jobs WHERE id=$1")
            .bind(own_job)
            .fetch_one(&pool)
            .await?;
    assert_eq!(current_job_contact, Some(id));
    assert_eq!(
        client
            .get(format!("{endpoint}/{detached}"))
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NOT NULL AND metadata='{}'::jsonb FROM public.memory_items WHERE id=$1")
        .bind(detached).fetch_one(&pool).await?,true);

    let idn = |name, email| {
        json!({
            "agent_id": editor.agent, "display_name": name, "email": email,
        })
    };
    let created = json_body(
        create(idn(
            "Canonical IDN contact",
            "Fixture <ÉQUIPE@XN--STRAE-OQA.de>",
        ))
        .bearer_auth(&edit_token)
        .send()
        .await?,
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(created["display_name"], "Canonical IDN contact");
    assert_eq!(created["identities"][0]["external_id"], "équipe@strasse.de");
    for equivalent in ["e\u{301}quipe@straße.de", "équipe@strasse.de"] {
        assert_eq!(
            create(idn("Duplicate IDN contact", equivalent))
                .bearer_auth(&edit_token)
                .send()
                .await?
                .status(),
            StatusCode::CONFLICT
        );
    }
    assert_eq!(
        create(idn("Rejected reserved email", "person@example.invalid"))
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.memory_items WHERE owner_agent_id=$1
             AND title IN ('Contact — Duplicate IDN contact', 'Contact — Rejected reserved email')",
        )
        .bind(editor.agent)
        .fetch_one(&pool)
        .await?,
        0,
    );

    server.abort();
    if let Some(country) = old_country {
        sqlx::query("UPDATE public.params SET value=$1 WHERE name='LOCALIZATION'")
            .bind(country)
            .execute(&pool)
            .await?;
    } else {
        sqlx::query("DELETE FROM public.params WHERE name='LOCALIZATION'")
            .execute(&pool)
            .await?;
    }
    Ok(())
}
