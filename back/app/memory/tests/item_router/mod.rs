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
fn rich_text_preserves_formatting_and_checks_visible_content() {
    let build = |text| Payload {
        text: Some(text),
        base64: None,
    };
    let prepare = |payload: &Payload,
                   media_type: Option<&str>,
                   title: Option<&str>,
                   keywords: Option<&[String]>| {
        let fields = items::Fields {
            media_type: media_type.unwrap_or("text/html").to_owned(),
            ..Default::default()
        };
        write::prepare(Some(payload), fields, title, keywords)
    };
    let draft = prepare(
        &build("<p>Le groupe préfère le thé.</p><p>Un retour<br>est prévu.</p>".into()),
        Some("text/html"),
        None,
        Some(&[" Plan ".into(), "plan".into()]),
    )
    .unwrap();
    assert_eq!(
        draft.visible,
        "Le groupe préfère le thé.\nUn retour\nest prévu."
    );
    assert_eq!(draft.keywords, Some(vec!["Plan".into()]));
    for html in [
        "<p>Open <strong><a href=\"https://example.invalid\">source</a></strong></p>",
        "https://example.invalid\r\n![partial",
    ] {
        assert!(prepare(&build(html.into()), Some("text/html"), None, None).is_ok());
    }
    for html in [
        "<p><strong>Token</strong>: Synthetic Only</p>",
        "<script>alert(1)</script>",
        "<p>Token: Synthetic Only</p>",
    ] {
        assert!(prepare(&build(html.into()), Some("text/html"), None, None).is_err());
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
    let (foreign, peer, _) = seed_agent(&mut tx).await?;
    let editor = role(&mut tx, owner, "MEMORY_EDIT", true).await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(peer)
        .bind(editor)
        .execute(&mut *tx)
        .await?;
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
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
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
    let routes = crate::app::memory::routes()
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, routes).await });
    crate::core::tls::install_default();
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
    // The administrative API accepts imports as well as native editorial bodies.
    // A metadata-only edit must not change the stored bytes or their identity.
    use base64::{Engine, engine::general_purpose::STANDARD};
    let markdown = "**Notes**\r\n\r\n[reference](https://example.invalid/path) ![unfinished";
    let import = json!({
        "owner_agent_id":agent,"media_type":"text/markdown","content_type":"text",
        "payload":{"base64":STANDARD.encode(markdown)},"filename":"reference.md",
        "valid_from":"2025-01-01T04:03:00Z","valid_until":"2030-01-01T00:00:00Z",
        "metadata":{"language":"en","group":"notes"},
        "source":{"source_kind":"import","source_ref":"manual-sample","metadata":{"origin":"example"}}
    });
    let imported = unpack(
        send(Method::POST, &endpoint, &edit_token, &import, false)
            .send()
            .await?,
        StatusCode::CREATED,
    )
    .await?;
    assert_eq!(imported["media_type"], "text/html");
    assert_eq!(imported["metadata"]["language"], "en");
    assert_eq!(imported["filename"], "reference.md");
    let sample = imported["id"].as_str().unwrap();
    let edit_sample = format!("{endpoint}/{sample}?actor_agent_id={agent}");
    let show_sample = format!("{endpoint}/{sample}?agent_id={agent}");
    let read_sample = || client.get(&show_sample).bearer_auth(&read_token).send();
    let original = unpack(read_sample().await?, StatusCode::OK).await?;
    assert!(
        original["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("<strong>Notes</strong>")
    );
    assert!(
        original["payload"]["text"]
            .as_str()
            .unwrap()
            .contains("https://example.invalid/path")
    );
    assert_eq!(original["source_refs"], json!(["manual-sample"]));
    let words = (0..51)
        .map(|i| format!("{}-{i}", "z".repeat(120)))
        .collect::<Vec<_>>();
    // The revision stores the filename in varchar(500), counted in characters.
    let filename = format!("{}.md", "é".repeat(497));
    let too_long = json!({"expected_revision":1,"filename":format!("x{filename}")});
    assert_eq!(
        send(Method::PUT, &edit_sample, &edit_token, &too_long, false)
            .send()
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let patch = json!({"expected_revision":1,"keywords":words,"metadata":{"group":"edited"},
        "filename":filename,"valid_until":null, "visibility":"private"});
    let updated = unpack(
        send(Method::PUT, &edit_sample, &edit_token, &patch, false)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(updated["keywords"], json!(words));
    assert_eq!(updated["metadata"]["group"], "edited");
    assert_eq!(updated["filename"], filename);
    assert!(updated["valid_until"].is_null());
    assert_eq!(updated["valid_from"], original["valid_from"]);
    assert_eq!(updated["content_hash"], original["content_hash"]);
    let after = unpack(read_sample().await?, StatusCode::OK).await?;
    assert_eq!(after["payload"], original["payload"]);
    let prior = unpack(
        client
            .get(format!("{show_sample}&revision=1"))
            .bearer_auth(&read_token)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(prior["filename"], "reference.md");
    assert_eq!(prior["metadata"]["group"], "notes");
    let forged = json!({"metadata":{"evidence_validator":"synthetic"}});
    assert_eq!(
        send(Method::PUT, &edit_sample, &edit_token, &forged, false)
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    let freeze = json!({"read_only":true});
    unpack(
        send(Method::PUT, &edit_sample, &edit_token, &freeze, false)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        send(
            Method::PUT,
            &edit_sample,
            &edit_token,
            &json!({"read_only":false}),
            false
        )
        .send()
        .await?
        .status(),
        StatusCode::FORBIDDEN
    );

    let body = format!("{} end", "x".repeat(2_097_153));
    let plain = json!({"owner_agent_id":agent,"media_type":"text/plain","payload":{"text":body}});
    let rich = unpack(
        send(Method::POST, &endpoint, &edit_token, &plain, false)
            .send()
            .await?,
        StatusCode::CREATED,
    )
    .await?;
    let text = unpack(
        client
            .get(format!(
                "{endpoint}/{}?agent_id={agent}",
                rich["id"].as_str().unwrap()
            ))
            .bearer_auth(&read_token)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        text["payload"]["text"].as_str().unwrap().len(),
        body.len() + 7
    );
    assert!(
        text["payload"]["text"]
            .as_str()
            .unwrap()
            .ends_with(" end</p>")
    );

    #[cfg(target_os = "linux")]
    {
        let root = crate::core::storage::configured_file_root().expect("Synthetic store");
        std::fs::create_dir_all(&root)?;
        let marker = root.join(".store-uuid");
        if !marker.exists() {
            let store: Uuid = sqlx::query_scalar(
                "INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk')
                ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
            )
            .fetch_one(&pool)
            .await?;
            std::fs::write(&marker, store.to_string())?;
        }
        let blob = STANDARD.encode([0, 1, 200, 3, 255, 0]);
        let raw = json!({"owner_agent_id":agent,"content_type":"binary","filename":"bytes.bin",
            "media_type":"application/octet-stream","payload":{"base64":blob}});
        let binary = unpack(
            send(Method::POST, &endpoint, &edit_token, &raw, false)
                .send()
                .await?,
            StatusCode::CREATED,
        )
        .await?;
        let binary_id = binary["id"].as_str().unwrap();
        let change = json!({"payload":{"base64":STANDARD.encode([0, 5, 9])}});
        unpack(
            send(
                Method::PUT,
                &format!("{endpoint}/{binary_id}?actor_agent_id={agent}"),
                &edit_token,
                &change,
                false,
            )
            .send()
            .await?,
            StatusCode::OK,
        )
        .await?;
        let mut check = pool.begin().await?;
        let read = crate::app::memory::read_file(
            &mut check,
            owner,
            agent,
            None,
            "file_read",
            json!({"uri":format!("memory://{binary_id}"),"offset":1,"max_chars":1}),
            false,
        )
        .await?;
        assert_eq!(read["encoding"], "base64");
        assert_eq!(read["offset_unit"], "byte");
        assert_eq!(read["content"], STANDARD.encode([5]));
        assert_eq!(read["next_offset"], 2);
        let row = crate::app::memory::browse_files(&mut check, agent, Some(binary_id), "", 0, 1)
            .await?
            .pop()
            .unwrap();
        let data = crate::app::memory::console_file_bytes(
            &mut check,
            agent,
            binary_id.parse()?,
            row["checksum"].as_str().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(data, [0, 5, 9]);
        assert!(
            crate::app::memory::console_file_bytes(
                &mut check,
                foreign,
                binary_id.parse()?,
                row["checksum"].as_str().unwrap(),
            )
            .await
            .is_err()
        );
        check.rollback().await?;
        for (version, expected) in [(1, blob), (2, STANDARD.encode([0, 5, 9]))] {
            let result = unpack(
                client
                    .get(format!(
                        "{endpoint}/{binary_id}?agent_id={agent}&revision={version}"
                    ))
                    .bearer_auth(&read_token)
                    .send()
                    .await?,
                StatusCode::OK,
            )
            .await?;
            assert_eq!(result["payload"]["base64"], expected);
        }
    }

    let masked = json!({"owner_agent_id":agent,"media_type":"text/plain",
        "payload":{"text":"Synthetic password=private-fixture. Other details remain."}});
    let accepted = unpack(
        send(Method::POST, &endpoint, &edit_token, &masked, false)
            .send()
            .await?,
        StatusCode::CREATED,
    )
    .await?;
    let item: Uuid = serde_json::from_value(accepted["id"].clone())?;
    let body: String = sqlx::query_scalar("SELECT content FROM public.memory_items WHERE id=$1")
        .bind(item)
        .fetch_one(&pool)
        .await?;
    assert!(body.contains("password=[redacted] Other details remain."));
    assert!(!body.contains("private-fixture"));
    let clean: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.memory_candidates c
         WHERE target_item_id=$1 AND to_jsonb(c)::text LIKE '%private-fixture%')",
    )
    .bind(item)
    .fetch_one(&pool)
    .await?;
    assert!(clean);
    let refused = json!({"owner_agent_id":agent,"media_type":"text/plain",
        "payload":{"text":"-----BEGIN PRIVATE KEY-----"}});
    assert_eq!(
        send(Method::POST, &endpoint, &edit_token, &refused, false)
            .send()
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let old_text = "<p>Bring 2 cups in 2026.</p>";
    let new_text = "<p>Bring <strong>3 cups</strong> in 2027.</p>";
    let input = json!({"owner_agent_id":agent,"media_type":"text/html","node_kind":"memory",
                       "temporal":{"month":2,"day":29},"keywords":["Plan 2","plan 2"],"payload":{"text":old_text}});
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
    for fields in [
        json!({"payload":{"text":"<p>guest<strong>@example.invalid</strong></p>"}}),
        json!({"title":"guest@example.invalid"}),
        json!({"keywords":["guest@example.invalid"]}),
        json!({"payload":{"text":"<p>Telegram: test_account</p>"}}),
        json!({"payload":{"text":"<p>See t.me/test_account</p>"}}),
        json!({"payload":{"text":"<p>Call +1 202 555 0142</p>"}}),
        json!({"payload":{"text":"<p>Address: 42 Example Street</p>"}}),
    ] {
        let mut rejected = input.clone();
        rejected
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        unpack(
            send(Method::POST, &endpoint, &edit_token, &rejected, true)
                .send()
                .await?,
            StatusCode::CONFLICT,
        )
        .await?;
    }
    // Even an otherwise valid personal note cannot create a Document node.
    let mut document = input.clone();
    document["node_kind"] = json!("document");
    unpack(
        send(Method::POST, &endpoint, &edit_token, &document, true)
            .send()
            .await?,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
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
    assert_eq!(created["title"], "Bring 2 cups in 2026.");
    assert_eq!(created["keywords"], json!(["Plan 2"]));
    assert_eq!(created["temporal"]["day"], 29);
    let mut other = input.clone();
    other["temporal"]["year"] = json!(2027);
    unpack(
        send(Method::POST, &endpoint, &edit_token, &other, true)
            .send()
            .await?,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await?;
    other["temporal"]["year"] = json!(2028);
    let dated = unpack(
        send(Method::POST, &endpoint, &edit_token, &other, true)
            .send()
            .await?,
        StatusCode::CREATED,
    )
    .await?;
    assert_ne!(dated["id"], created["id"]);
    // Older notes can have a custom title independent of the body.
    sqlx::query("UPDATE public.memory_items SET title='Calendar note' WHERE id=$1")
        .bind(Uuid::parse_str(dated["id"].as_str().unwrap())?)
        .execute(&pool)
        .await?;
    let dated_url = format!(
        "{endpoint}/{}?actor_agent_id={agent}",
        dated["id"].as_str().unwrap()
    );
    let mut reschedule = json!({"expected_revision":1,"payload":{"text":old_text},"temporal":{"weekday":2,"hour":9}});
    let moved = unpack(
        send(Method::PUT, &dated_url, &edit_token, &reschedule, true)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(moved["revision"], 2);
    assert_eq!(moved["title"], "Calendar note");
    assert_eq!(moved["temporal"]["weekday"], 2);
    reschedule.as_object_mut().unwrap().remove("temporal");
    reschedule["expected_revision"] = json!(2);
    let replay = unpack(
        send(Method::PUT, &dated_url, &edit_token, &reschedule, true)
            .send()
            .await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(replay["revision"], 2);
    assert_eq!(replay["temporal"], moved["temporal"]);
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
    assert_eq!(updated["keywords"], json!(["Plan 2"]));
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
    assert_eq!(historical["temporal"], created["temporal"]);
    assert!(current["temporal"].is_null());
    assert_eq!(historical["content_hash"], created["content_hash"]);
    assert_eq!(current["payload"]["text"], new_text);
    assert_eq!(
        read(&format!("{endpoint}/{id}")).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    let doc = Uuid::new_v4();
    let summary = "<p>A short synopsis</p>";
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES ($1,'document') RETURNING id
        ), document AS (
            INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
                resource_id,content,content_hash,summary_resource_id,summary_content,
                summary_content_hash,summary_size_bytes)
            SELECT $1,id,'document','Synthetic reference',$2,'native',$1::uuid::text,
                   'Private original',repeat('0',64),gen_random_uuid()::text,$3,
                   encode(sha256(convert_to($3,'UTF8')),'hex'),octet_length($3::text)
            FROM config RETURNING id
        ) INSERT INTO public.memory_items(id,owner_user_id,node_kind,resource_id,content_hash)
          SELECT id,$2,'document','',repeat('0',64) FROM document",
    )
    .bind(doc)
    .bind(owner)
    .bind(summary)
    .execute(&pool)
    .await?;
    let direct = format!("{endpoint}/{doc}?revision=10");
    let synthesis = unpack(read(&direct).send().await?, StatusCode::OK).await?;
    assert_eq!(synthesis["payload"]["text"], summary);
    assert_eq!(synthesis["revision"], 1);
    assert_eq!(synthesis["access"]["can_write"], true);
    let explicit = format!("{direct}&agent_id={agent}");
    assert_eq!(
        read(&explicit).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    let linked = format!("{endpoint}/{id}/links?actor_agent_id={agent}");
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
                 VALUES(gen_random_uuid(), $1, $2, 'references')",
    )
    .bind(id)
    .bind(doc)
    .execute(&pool)
    .await?;
    assert_eq!(
        unpack(read(&linked).send().await?, StatusCode::OK).await?,
        json!([])
    );
    sqlx::query("UPDATE public.share_configs SET global_access=1 WHERE id=$1")
        .bind(doc)
        .execute(&pool)
        .await?;
    let shared = unpack(read(&explicit).send().await?, StatusCode::OK).await?;
    assert_eq!(shared["access"]["can_write"], false);
    assert_eq!(shared["payload"]["text"], summary);
    assert_eq!(
        unpack(read(&linked).send().await?, StatusCode::OK).await?[0]["target_item_id"],
        json!(doc)
    );
    sqlx::query("UPDATE public.share_configs SET global_access=0 WHERE id=$1")
        .bind(doc)
        .execute(&pool)
        .await?;
    assert_eq!(
        unpack(read(&linked).send().await?, StatusCode::OK).await?,
        json!([])
    );
    assert_eq!(
        read(&explicit).send().await?.status(),
        StatusCode::FORBIDDEN
    );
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
    assert!(revisions[0].get("task_id").is_none());
    assert!(revisions[0].get("content").is_none());
    let history = format!("{endpoint}/{id}/revisions");
    let scoped = format!("{history}?agent_id={agent}");
    for (url, status) in [
        (history.clone(), StatusCode::FORBIDDEN),
        (
            format!("{history}?agent_id={foreign}"),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("{scoped}&limit=oops"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            format!("{scoped}&limit=501"),
            StatusCode::OK,
        ),
    ] {
        assert_eq!(read(&url).send().await?.status(), status);
    }

    // Historical metadata is independent of the current editing profile and
    // recall window, but remains subject to live evidence and role checks.
    sqlx::query("UPDATE public.memory_revisions SET temporal='{\"day\":14}' WHERE item_id=$1 AND revision=1")
        .bind(id).execute(&pool).await?;
    sqlx::query("UPDATE public.memory_items SET metadata=metadata || '{\"evidence_validator\":\"conversation\"}'::jsonb,
                 valid_until=now() - interval '1 day' WHERE id=$1")
        .bind(id).execute(&pool).await?;
    let listed = unpack(
        read(&format!("{scoped}&limit=500")).send().await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        listed[0]["temporal"],
        json!({
            "day":14,"year":null,"month":null,"weekday":null,"hour":null,"minute":null
        })
    );
    assert_eq!(listed[1], revisions[0]);
    assert_eq!(
        unpack(read(&item_url).send().await?, StatusCode::OK).await?["payload"]["text"],
        new_text
    );
    sqlx::query("UPDATE public.memory_sources SET metadata='{\"evidence_validator\":\"revoked\"}' WHERE item_id=$1")
        .bind(id).execute(&pool).await?;
    assert_eq!(read(&scoped).send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        read(&item_url).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(read(&linked).send().await?.status(), StatusCode::FORBIDDEN);
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code='AGENT_MANAGE_ALL'",
    )
    .bind(reader)
    .execute(&pool)
    .await?;
    assert_eq!(
        unpack(read(&history).send().await?, StatusCode::OK).await?,
        listed
    );
    assert_eq!(read(&scoped).send().await?.status(), StatusCode::FORBIDDEN);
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
    let erase = |url: &str, bearer: &str| client.delete(url).bearer_auth(bearer);
    for (url, bearer, status) in [
        (&write_url, &read_token, StatusCode::FORBIDDEN),
        (&write_url, &edit_token, StatusCode::FORBIDDEN), // revoked evidence
        (
            &format!("{endpoint}/{id}"),
            &edit_token,
            StatusCode::FORBIDDEN,
        ),
        (
            &format!("{endpoint}/{doc}?actor_agent_id={agent}"),
            &edit_token,
            StatusCode::FORBIDDEN,
        ),
        (
            &format!("{endpoint}/{id}?actor_agent_id={foreign}"),
            &edit_token,
            StatusCode::NOT_FOUND,
        ),
        (
            &format!("{endpoint}/{id}?actor_agent_id=0"),
            &edit_token,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(erase(url, bearer).send().await?.status(), status);
    }
    sqlx::query("UPDATE public.memory_items SET metadata='{}',read_only=true,deletion_protected=true WHERE id=$1")
        .bind(id).execute(&pool).await?;
    assert_eq!(
        erase(&write_url, &edit_token).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    // Unknown historical storage must leave both the live item and its revisions intact.
    sqlx::query("UPDATE public.memory_items SET deletion_protected=false WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE public.memory_revisions SET provider_code='unavailable' WHERE item_id=$1 AND revision=1")
        .bind(id).execute(&pool).await?;
    assert_eq!(
        erase(&write_url, &edit_token).send().await?.status(),
        StatusCode::CONFLICT
    );
    sqlx::query(
        "UPDATE public.memory_revisions SET provider_code='native' WHERE item_id=$1 AND revision=1",
    )
    .bind(id)
    .execute(&pool)
    .await?;
    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await?;
    notices.listen(crate::core::websocket::CHANNEL).await?;
    let (a, b) = tokio::try_join!(
        erase(&write_url, &edit_token).send(),
        erase(&write_url, &edit_token).send()
    )?;
    let (committed, duplicate) = if a.status().is_success() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(duplicate.status(), StatusCode::NOT_FOUND);
    let result = unpack(committed, StatusCode::OK).await?;
    assert_eq!(result, json!({"memory_id":id,"resources_deleted":2}));
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let event: Value = serde_json::from_str(notices.recv().await?.payload())?;
            if event["name"] == "memory.delete" && event["data"]["id"] == json!(id) {
                assert_eq!(
                    event,
                    json!({"name":"memory.delete","room":null,"data":{"id":id,"personal":true}})
                );
                break Ok::<_, Box<dyn std::error::Error>>(());
            }
        }
    })
    .await??;
    crate::app::memory::realtime::check_deletion(&pool, id, owner, editor, peer).await?;
    assert_eq!(
        erase(&write_url, &edit_token).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(read(&history).send().await?.status(), StatusCode::NOT_FOUND);
    let scrubbed: bool = sqlx::query_scalar(
        "SELECT deleted_at IS NOT NULL AND deleted_by=$2 AND content='' AND resource_id='forgotten'
          AND NOT EXISTS (SELECT FROM public.memory_revisions WHERE item_id=$1)
          AND NOT EXISTS (SELECT FROM public.memory_sources WHERE item_id=$1)
          AND NOT EXISTS (SELECT FROM public.memory_links WHERE source_item_id=$1 OR target_item_id=$1)
          AND NOT EXISTS (SELECT FROM public.memory_automation_jobs WHERE kind='semantic_index'
                          AND payload->>'item_id'=$1::uuid::text)
          AND (SELECT count(*) FROM public.memory_candidates WHERE target_item_id=$1
               AND metadata->>'forget_kind'='explicit' AND content='[forgotten]' AND status='rejected')=2
         FROM public.memory_items WHERE id=$1",
    ).bind(id).bind(owner).fetch_one(&pool).await?;
    assert!(scrubbed);
    #[cfg(target_os = "linux")]
    crate::app::memory::forgetting::verify_storage(
        &state,
        agent,
        owner,
        &edit_token,
        &client,
        &endpoint,
    )
    .await?;
    sqlx::query("UPDATE public.assignments SET deleted_at=now() WHERE user_id=$1 AND role_id=$2")
        .bind(owner)
        .bind(reader)
        .execute(&pool)
        .await?;
    assert_eq!(
        read(&item_url).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(read(&history).send().await?.status(), StatusCode::FORBIDDEN);
    server.abort();
    Ok(())
}
