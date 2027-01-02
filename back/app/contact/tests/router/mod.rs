mod acquisition;
mod directory_resources;
mod messenger;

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
    crypto::Encryption, params,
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
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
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

// Indexing and storage cleanup share the PostgreSQL channel with client
// notifications. Skip only their exact private, payload-free envelopes.
async fn next_memory_notice(
    notices: &mut sqlx::postgres::PgListener,
) -> Result<Value, Box<dyn std::error::Error>> {
    loop {
        let notice: Value = serde_json::from_str(notices.recv().await?.payload())?;
        if notice != json!({"name":"memory.index","room":null,"data":null})
            && notice != json!({"name":"memory.cleanup","room":null,"data":null})
        {
            return Ok(notice);
        }
    }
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
    let origin = format!("http://{}", listener.local_addr()?);
    let endpoint = format!("{origin}/api/contacts");
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
        secure_cookies: false,
    };
    let app = routes()
        .merge(unconfigured_forget())
        .merge(crate::app::contact::memory_port::routes())
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    crate::core::tls::install_default();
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
    let personal = format!("{origin}/api/address-books/personal");
    let open = || client.get(&personal).bearer_auth(&read_token).send();
    let lookup = || client.get(&personal).query(&[("existing", true)]).bearer_auth(&read_token).send();
    assert_eq!(json_body(lookup().await?, StatusCode::OK).await?["connection_id"], Value::Null);
    let (first, concurrent) = tokio::try_join!(open(), open())?;
    let book = json_body(first, StatusCode::OK).await?;
    assert_eq!(book, json_body(concurrent, StatusCode::OK).await?);
    let account: i32 = serde_json::from_value(book["connection_id"].clone())?;
    let version = || sqlx::query_scalar::<_, String>(
        "SELECT xmin::text FROM public.connections WHERE id=$1",
    ).bind(account).fetch_one(&pool);
    let before = version().await?;
    assert_eq!(json_body(lookup().await?, StatusCode::OK).await?["connection_id"], account);
    assert_eq!(book, json_body(open().await?, StatusCode::OK).await?);
    assert_eq!(before, version().await?, "reopening must not rewrite the account");
    assert_eq!(client.get(&personal).bearer_auth(&no_access).send().await?.status(), StatusCode::FORBIDDEN);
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
    // The existing Python writer hashes an ephemeral editorial fragment.
    // An identical digest lets both runtimes reuse the same semantic index.
    let (digest, size, fingerprint, excerpt, body): (String, i64, String, String, Option<String>) =
        sqlx::query_as(
            "SELECT item.content_hash, item.size_bytes, item.semantic_fingerprint,
                    source.excerpt, item.content
             FROM public.memory_items item JOIN public.memory_sources source
               ON source.item_id = item.id AND source.content_hash = item.content_hash
             WHERE item.id = $1 AND source.source_kind='messenger_contact'",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        digest,
        "eff73589cc35d3de083f1288442e7fc74c969c3bd63e1827d0f1035c7d91f5cd"
    );
    assert_eq!(size, 251);
    assert_eq!(
        fingerprint,
        "b4ca5c5453ed22cdea9754a300575e939b7c646e41624e52e20f588bcfa1bf69"
    );
    assert!(excerpt.contains("• Téléphone : 01 22 33 44 (FR)"));
    assert!(body.is_none());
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
            .delete(&contact_url)
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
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

    let rename = json!({"display_name":"Renamed & <Bob> [équipe] 'here'"});
    for _ in 0..2 {
        let changed = json_body(
            edit(rename.clone()).bearer_auth(&edit_token).send().await?,
            StatusCode::OK,
        )
        .await?;
        assert_eq!(changed["identities"], contact["identities"]);
        assert_eq!(changed["coordinates"], contact["coordinates"]);
        let state: (i32, i32, i32, i32, i64, i64) = sqlx::query_as(
            "SELECT revision, lock_version, created_by, updated_by,
                    (SELECT count(*) FROM public.memory_revisions WHERE item_id=$1 AND content IS NULL),
                    (SELECT count(*) FROM public.memory_automation_jobs
                     WHERE kind='semantic_index' AND payload->>'item_id'=$1::uuid::text)
             FROM public.memory_items WHERE id=$1",
        ).bind(id).fetch_one(&pool).await?;
        assert_eq!(state, (2, 3, editor.user, editor.user, 2, 2));
    }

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
    assert_eq!(revisions, vec![(1, true), (2, true), (3, true), (4, true)]);

    let (a, b) = (pool.begin().await?, pool.begin().await?);
    let mut read = pool.acquire().await?;
    let snapshot = resources::read(&mut read, editor.agent, id)
        .await
        .map_err(|e| format!("{e:?}"))?
        .unwrap();
    let tag = snapshot["etag"].as_str().unwrap();
    assert!(
        resources::memory_json(&mut read, reader.agent, id)
            .await?
            .is_none()
    );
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
    // One topic already belongs to both contacts. Coalesce its duplicate
    // membership, retain its other note, and move the independent topic.
    let overlap = Uuid::new_v4();
    let separate = Uuid::new_v4();
    let other_note = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash)
         SELECT item,$1,item::text,'Synthetic topic reference',repeat('0',64)
         FROM unnest($2::uuid[]) AS entries(item)",
    ).bind(editor.agent).bind(&[overlap, separate, other_note][..]).execute(&pool).await?;
    let merged_scope = Uuid::new_v4();
    let retained_scope = Uuid::new_v4();
    let moved_scope = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_topic_contact_scopes(id,owner_agent_id,topic_item_id,contact_item_id)
         VALUES($1,$4,$5,$7),($2,$4,$5,$8),($3,$4,$6,$7)",
    ).bind(merged_scope).bind(retained_scope).bind(moved_scope).bind(editor.agent)
        .bind(overlap).bind(separate).bind(detached).bind(id).execute(&pool).await?;
    sqlx::query(
        "INSERT INTO public.memory_topic_contact_items(id,scope_id,item_id,source_kind,source_ref)
         VALUES(gen_random_uuid(),$1,$3,'synthetic','source'),
               (gen_random_uuid(),$2,$3,'synthetic','retained'),
               (gen_random_uuid(),$1,$4,'synthetic','other')",
    ).bind(merged_scope).bind(retained_scope).bind(note).bind(other_note).execute(&pool).await?;
    sqlx::query("UPDATE public.contact_discovery_jobs SET contact_item_id=$1 WHERE id=$2")
        .bind(detached)
        .bind(own_job)
        .execute(&pool)
        .await?;
    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await?;
    notices.listen(crate::core::websocket::CHANNEL).await?;
    let merge_url = format!("{endpoint}/{detached}/merge");
    for request in [
        client
            .post(&endpoint)
            .header("content-type", "application/json")
            .body("{"),
        client
            .patch(&contact_url)
            .header("content-type", "text/plain")
            .body("{}"),
        client
            .post(&merge_url)
            .json(&json!({"target_contact_item_id":"private-invalid-id"})),
    ] {
        let error = json_body(
            request.bearer_auth(&edit_token).send().await?,
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await?;
        assert_eq!(error["detail"][0]["loc"][0], "body");
        assert!(!error.to_string().contains("private-invalid-id"));
    }
    let before: i32 =
        sqlx::query_scalar("SELECT lock_version FROM public.memory_items WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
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
    assert_eq!(merged["contact"]["linked_memory_count"], 2);
    assert_eq!(merged["rewired"]["topic_scopes"], 2);
    let links: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT s.id,count(i.id) FROM public.memory_topic_contact_scopes s
         LEFT JOIN public.memory_topic_contact_items i ON s.id=i.scope_id
         WHERE s.contact_item_id=$1 GROUP BY s.id ORDER BY count(i.id)",
    ).bind(id).fetch_all(&pool).await?;
    assert_eq!(links, vec![(moved_scope, 0), (retained_scope, 2)]);
    assert_eq!(merged["rewired"]["memories"], 1);
    assert_eq!(merged["rewired"]["work_items"], 0);
    assert!(merged["rewired"].get("tasks").is_none());
    let after: i32 = sqlx::query_scalar("SELECT lock_version FROM public.memory_items WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(after, before + 3);
    let retired: (i32, i32, bool) = sqlx::query_as(
        "SELECT lock_version, deleted_by, title_is_projection FROM public.memory_items WHERE id=$1",
    )
    .bind(detached)
    .fetch_one(&pool)
    .await?;
    assert_eq!(retired, (2, editor.user, true));

    let wait = std::time::Duration::from_secs(3);
    assert_eq!(
        tokio::time::timeout(wait, next_memory_notice(&mut notices)).await??,
        json!({"name":"memory.update","room":null,"data":{"id":id}})
    );
    let deletion = tokio::time::timeout(wait, next_memory_notice(&mut notices)).await??;
    assert_eq!(
        deletion,
        json!({"name":"memory.delete","room":null,"data":{"id":detached,"survivor":id}})
    );
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(150),
        next_memory_notice(&mut notices),
    ).await.is_err());
    let policy = crate::WEBSOCKET_POLICIES
        .events
        .iter()
        .find(|policy| policy.subject == "memory")
        .unwrap();
    let owner = Actor::authenticate(&state, &HeaderMap::new(), &edit_token)
        .await
        .unwrap();
    let foreign = Actor::authenticate(&state, &HeaderMap::new(), &no_access)
        .await
        .unwrap();
    let data = &deletion["data"];
    for actor in [&owner, &foreign] {
        assert!(
            (policy.allow)(&pool, actor, "delete", None, data)
                .await?
                .is_none()
        );
    }
    grant(&mut *pool.acquire().await?, editor.role, "MEMORY_ACCESS").await?;
    // Managed cards always render the current directory, even when a client
    // asks for a revision that has never been stored.
    let memory = |agent: i32, bearer: &str| {
        client
            .get(format!("{origin}/api/memory/items/{id}?agent_id={agent}&revision=45"))
            .bearer_auth(bearer)
            .send()
    };
    let detail = json_body(memory(editor.agent, &edit_token).await?, StatusCode::OK).await?;
    let text = detail["payload"]["text"].as_str().unwrap();
    let card: Value = serde_json::from_str(text)?;
    assert_eq!(card["memory_item_id"], json!(id));
    assert_eq!(card["display_name"], winner["display_name"]);
    assert_eq!(card["identities"].as_array().unwrap().len(), 2);
    assert_eq!(detail["size_bytes"], json!(text.len()));
    assert_eq!(
        memory(outsider.agent, &no_access).await?.status(),
        StatusCode::FORBIDDEN
    );
    let allowed = (policy.allow)(&pool, &owner, "delete", None, data)
        .await?
        .unwrap();
    assert_eq!(allowed["id"], json!(detached));
    assert_eq!(allowed["lock_version"], 2);
    assert!(allowed.get("survivor").is_none());
    let wrong = json!({"id":detached,"survivor":note});
    assert!(
        (policy.allow)(&pool, &owner, "delete", None, &wrong)
            .await?
            .is_none()
    );
    drop(notices);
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

    sqlx::query(
        "DELETE FROM public.role_privileges WHERE role_id=$1
                 AND privilege_id=(SELECT id FROM public.privileges WHERE code='AGENT_MANAGE_ALL')",
    )
    .bind(reader.role)
    .execute(&pool)
    .await?;
    for url in [&contact_url, &own_page] {
        assert_eq!(
            client
                .get(url)
                .bearer_auth(&read_token)
                .send()
                .await?
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    grant(&mut *pool.acquire().await?, editor.role, "MEMORY_EDIT").await?;
    assert_eq!(
        client
            .delete(&contact_url)
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        client
            .get(&contact_url)
            .bearer_auth(&edit_token)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    let addresses = ["SENT@example.org", "sent@example.org", "invalid", "second@example.org"]
        .map(str::to_owned);
    for _ in 0..2 {
        crate::app::contact::observe_sent_recipients(&pool, editor.agent, &addresses)
            .await.expect("projecting accepted recipients");
    }
    let mut db = pool.acquire().await?;
    for address in ["sent@example.org", "second@example.org"] {
        assert!(directory::is_known_mail_contact(&mut db, editor.agent, address).await?);
        assert!(!directory::is_known_mail_contact(&mut db, reader.agent, address).await?);
    }
    drop(db);
    let long_name = "É".repeat(501);
    let long_email = format!("{}@example.org", "a".repeat(274));
    let phones: Vec<_> = (0..51)
        .map(|i| json!({"number":i.to_string(),"label":"x".repeat(81)}))
        .collect();
    let large = json_body(
        create(json!({"agent_id":editor.agent,"display_name":long_name,"email":long_email,
            "coordinates":{"phone_numbers":phones,"postal_addresses":[{"street":"S".repeat(1001)}]}}))
            .bearer_auth(&edit_token).send().await?,
        StatusCode::CREATED,
    ).await?;
    assert_eq!(large["display_name"], long_name);
    assert_eq!(large["identities"][0]["external_id"], long_email);
    assert_eq!(
        large["coordinates"]["phone_numbers"]
            .as_array()
            .unwrap()
            .len(),
        51
    );
    assert_eq!(
        large["coordinates"]["postal_addresses"][0]["street"],
        "S".repeat(1001)
    );
    let search = client
        .get(&endpoint)
        .bearer_auth(&edit_token)
        .query(&[
            ("agent_id", editor.agent.to_string()),
            ("q", long_name),
            ("limit", "1001".into()),
        ])
        .send()
        .await?;
    assert_eq!(json_body(search, StatusCode::OK).await?["total"], 1);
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

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_contact_reconciliation_fences_evidence_and_scopes_mail()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::contact::{is_known_mail_contact, reconciliation};
    use std::collections::BTreeSet;

    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let owner = account(&mut tx, "CONTACT_EDIT").await?.agent;
    let other = account(&mut tx, "CONTACT_EDIT").await?.agent;
    for (agent, name, email) in [
        (owner, "Élise Test", "first@example.org"),
        (owner, "TEST Elise", "other@example.org"),
        (other, "Élise Test", "unrelated@example.org"),
    ] {
        let input =
            serde_json::from_value(json!({"agent_id":agent,"display_name":name,"email":email}))?;
        edits::create(&mut tx, None, input)
            .await
            .expect("valid contact");
    }
    assert!(is_known_mail_contact(&mut tx, owner, "Test <FIRST@EXAMPLE.ORG>").await?);
    assert!(!is_known_mail_contact(&mut tx, other, "first@example.org").await?);
    assert!(!is_known_mail_contact(&mut tx, owner, "Élise Test").await?);
    let empty = BTreeSet::new();
    fn count_all<'a>(
        _: &'a mut PgConnection,
        ids: &'a [String],
    ) -> futures_util::future::BoxFuture<'a, Result<i64, sqlx::Error>> {
        Box::pin(std::future::ready(Ok(ids.len() as i64)))
    }
    let before = reconciliation::count(&mut tx, count_all).await?;
    let candidate = reconciliation::candidates(&mut tx, &empty, before as usize)
        .await?
        .into_iter()
        .find(|candidate| candidate.agent_id == owner)
        .expect("same normalized words");
    assert_eq!(candidate.similarity, 1.);
    let excluded = BTreeSet::from([candidate.fingerprint.clone()]);
    assert_eq!(
        reconciliation::candidates(&mut tx, &excluded, before as usize).await?.len() + 1,
        before as usize,
    );
    let job = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.contact_discovery_jobs
            (id,agent_id,source_kind,source_ref,observation_key,coordinate,context,status,contact_item_id)
         VALUES ($1,$2,'synthetic','reference',$3,'{}','{}','success',$4)"
    ).bind(job).bind(owner).bind(job.to_string()).bind(candidate.source_contact_item_id)
        .execute(&mut *tx).await?;
    assert!(
        !reconciliation::apply(&mut tx, &candidate)
            .await
            .expect("stale evidence")
    );
    let fresh = reconciliation::candidates(&mut tx, &excluded, before as usize)
        .await?
        .into_iter()
        .find(|candidate| candidate.agent_id == owner)
        .expect("new evidence");
    let evidence = reconciliation::evidence(&mut tx, &fresh).await?;
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0]["source_ref"], "reference");
    assert!(
        reconciliation::apply(&mut tx, &fresh)
            .await
            .expect("fresh merge")
    );
    assert!(
        !reconciliation::apply(&mut tx, &fresh)
            .await
            .expect("duplicate merge")
    );
    assert_eq!(
        reconciliation::evidence(&mut tx, &fresh).await?[0]["contact"],
        json!(fresh.target_contact_item_id)
    );
    assert!(is_known_mail_contact(&mut tx, owner, "first@example.org").await?);
    assert!(is_known_mail_contact(&mut tx, owner, "other@example.org").await?);
    assert_eq!(reconciliation::count(&mut tx, count_all).await? + 1, before);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_contact_reachable_humans_use_exact_routes_and_private_aliases()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::contact::reachable::{Route, list_reachable_humans};
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let owner = account(&mut tx, "CONTACT_EDIT").await?;
    let other = account(&mut tx, "CONTACT_EDIT").await?;
    let mut canonical = Uuid::nil();
    for (agent, name) in [(other.agent, "Private"), (owner.agent, "Canonical")] {
        let input = serde_json::from_value(
            json!({"agent_id":agent,"display_name":name,"email":"a@example.org"}),
        )?;
        canonical = edits::create(&mut tx, None, input)
            .await
            .expect("valid contact")
            .card.memory_item_id;
        sqlx::query(
            "INSERT INTO public.memory_contact_identities
                (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,galaris_user_id)
             VALUES (gen_random_uuid(),$1,$2,'messenger','matrix','Case',NULL),
                    (gen_random_uuid(),$1,$2,'galaris_user','galaris',$3,$4)"
        ).bind(agent).bind(canonical).bind(owner.user.to_string()).bind(owner.user).execute(&mut *tx).await?;
    }
    let route = |platform: &str, id: &str, name: &str| Route {
        connection_id: 1,
        service_id: 2,
        platform: platform.into(),
        messenger_user_id: Uuid::new_v4(),
        external_id: id.into(),
        display_name: name.into(),
        galaris_user_id: None,
        is_ai: false,
        agent_id: None,
    };
    let mut routes = vec![
        Route {
            is_ai: true,
            ..route("matrix", "bot", "AI")
        },
        Route {
            agent_id: Some(other.agent),
            ..route("matrix", "agent", "Automated")
        },
        route("matrix", "Case", "Incoming"),
        route("matrix", "case", "different"),
        Route {
            galaris_user_id: Some(owner.user),
            ..route("internal", "local", "Zulu")
        },
    ];
    routes.extend((0..501).map(|i| route("elsewhere", &format!("person-{i}"), "other")));
    routes.push(route("mail", "a@example.org", "Winner"));
    let humans = list_reachable_humans(&mut tx, owner.agent, routes).await?;
    assert_eq!(humans.len(), 503);
    assert_eq!(humans[0].display_name, "Canonical");
    assert_eq!(humans[0].contact_item_id, Some(canonical));
    assert_eq!(humans[0].platform, "matrix");
    assert_eq!(humans[0].user_id, "Case");
    assert!(humans[1].contact_item_id.is_none());
    assert_eq!(humans[1].user_id, "case");
    tx.rollback().await?;
    Ok(())
}
