use std::time::Duration;

use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;

#[test]
fn keywords_retain_long_values_and_large_collections() {
    let list: Vec<_> = (0..60)
        .map(|id| format!("{}-{id}", "a".repeat(150)))
        .collect();
    assert_eq!(normalize_keywords(list.clone()).unwrap(), list);
    assert!(normalize_keywords(vec!["invalid\0keyword".to_owned()]).is_err());
}

async fn user(pool: &PgPool, privileges: &[&str]) -> (i32, String) {
    let nonce = Uuid::new_v4().simple().to_string();
    let user = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("native-data-{nonce}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("native-data-{nonce}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_synthetic_native_data_{nonce}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
         VALUES($1,'Synthetic Data editor','synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(&token)))
    .execute(pool)
    .await
    .unwrap();
    (user, token)
}

async fn json_response(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn api() -> (PgPool, reqwest::Client, String, tokio::task::JoinHandle<()>) {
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/documents", listener.local_addr().unwrap());
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let app = crate::app::document::routes().with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    (pool, client, base, server)
}

async fn create_data(client: &reqwest::Client, base: &str, owner: i32, token: &str) -> Value {
    json_response(
        client.post(base).bearer_auth(token).header("content-type", "application/json").body(json!({
            "title":"Synthetic native Data","owner_kind":"user","owner_id":owner,"document_format":"data"
        }).to_string()),
        StatusCode::CREATED,
    ).await
}

async fn seal(pool: &PgPool, id: Uuid) {
    // A denied HTTP restore can return before SQLx finishes its queued
    // rollback. Wait for the Document row before making its synthetic timer
    // due, otherwise the worker's SKIP LOCKED is allowed to skip this version.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM public.documents WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE public.document_automation_jobs SET available_at=clock_timestamp()
         WHERE kind='document_revision' AND idempotency_key='document_revision:' || $1::uuid",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    super::super::drain_for_test(pool).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_native_data_editor_checks_live_rights_and_seals_the_saved_source() {
    let (pool, client, base, server) = api().await;
    let (owner, owner_token) = user(&pool, &["DOCUMENT_EDIT"]).await;
    let (collaborator, collaborator_token) = user(&pool, &["DOCUMENT_EDIT"]).await;
    let (compat_user, compat_token) = user(&pool, &["DATASET_EDIT"]).await;
    let initial = create_data(&client, &base, owner, &owner_token).await;
    let id = Uuid::parse_str(initial["id"].as_str().unwrap()).unwrap();
    let url = format!("{base}/{id}");
    let get = |suffix: &str| {
        client
            .get(format!("{url}{suffix}"))
            .bearer_auth(&owner_token)
    };
    let patch = |token: &str, suffix: &str, input: Value| {
        client
            .patch(format!("{url}{suffix}"))
            .bearer_auth(token)
            .header("X-Editorial-Profile-Version", "1")
            .header("content-type", "application/json")
            .body(input.to_string())
    };
    let original = get("/source").send().await.unwrap().text().await.unwrap();
    let r1 = initial["revision"].as_i64().unwrap();
    let lock1 = initial["lock_version"].as_i64().unwrap();
    let source = " \r\n { \"é\": 9999999999999999999999999999999999, \"list\": [true, null] }\r\n";
    let autosave = json!({
        "expected_revision":r1,"expected_lock_version":lock1,
        "payload":{"text":source},"media_type":"application/json",
        "title":"Updated synthetic Data","keywords":[" Straße ","STRASSE",""],
        "filename":"data.json","metadata":{"origin":"synthetic"},"read_only":false,
        "visibility":initial["visibility"], "valid_from":"2026-04-04T10:00:00Z",
        "valid_until":null, "temporal":{"year":2026,"month":4,"day":4}
    });

    json_response(
        client
            .patch(&url)
            .bearer_auth(&owner_token)
            .header("content-type", "application/json")
            .body(autosave.to_string()),
        StatusCode::CONFLICT,
    )
    .await;
    json_response(
        patch(&owner_token, "", json!({"payload":{"text":source}})),
        StatusCode::CONFLICT,
    )
    .await;
    json_response(
        patch(
            &owner_token,
            "",
            json!({
                "payload":{"text":"{\"a\":1,\"a\":2}"},"expected_revision":r1,
            }),
        ),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let saved = json_response(patch(&owner_token, "", autosave.clone()), StatusCode::OK).await;
    let r2 = r1 + 1;
    let lock2 = lock1 + 1;
    assert_eq!(saved["revision"], r2);
    assert_eq!(saved["lock_version"], lock2);
    assert_eq!(saved["primary_url"], format!("data://{id}"));
    assert_eq!(saved["media_type"], "application/json");
    assert_eq!(saved["title"], "Updated synthetic Data");
    assert_eq!(saved["keywords"], json!(["Straße"]));
    assert_eq!(saved["filename"], "data.json");
    assert_eq!(saved["metadata"]["origin"], "synthetic");
    assert_eq!(saved["temporal"]["year"], 2026);
    assert!(saved["valid_from"].is_string());
    assert!(saved["valid_until"].is_null());
    json_response(
        patch(&owner_token, "", json!({"filename":"unversioned.json"})),
        StatusCode::CONFLICT,
    )
    .await;
    let unchanged = json_response(
        patch(&owner_token, "", json!({"metadata":{"origin":"synthetic"}})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(unchanged, saved);
    json_response(
        patch(
            &owner_token,
            "",
            json!({"metadata":{"document_attachments":[{"id":"forged"}]}}),
        ),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(saved["content_hash"], hex::encode(Sha256::digest(source)));
    assert_eq!(saved["size_bytes"], source.len());
    assert_eq!(saved["access"]["can_write"], true);
    json_response(patch(&owner_token, "", autosave), StatusCode::CONFLICT).await;
    let noop = json_response(
        patch(
            &owner_token,
            "",
            json!({
                "expected_revision":r2,"expected_lock_version":lock2,
                "payload":{"base64":STANDARD.encode(source)},"keywords":["Straße"],
            }),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(noop, saved);

    let detail = json_response(get(""), StatusCode::OK).await;
    assert_eq!(detail["item"]["payload"]["text"], source);
    let download = get("/source").send().await.unwrap();
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(download.bytes().await.unwrap().as_ref(), source.as_bytes());
    let first = get(&format!("/source?revision={r1}")).send().await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.text().await.unwrap(), original);

    let share: Uuid = sqlx::query_scalar("SELECT share_id FROM public.documents WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,id,'data-edit-' || gen_random_uuid(),'Synthetic','Editor' FROM title RETURNING id",
    ).bind(collaborator).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
           VALUES(gen_random_uuid(),$1,$2,false),(gen_random_uuid(),$1,$3,true)",
    )
    .bind(share)
    .bind(collaborator)
    .bind(compat_user)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
         VALUES(gen_random_uuid(),$1,$2,true)",
    )
    .bind(share)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();

    let metadata =
        json!({"title":"Acting as the Agent","metadata":{"topic":"science"},"expected_revision":r2,"expected_lock_version":lock2});
    json_response(
        patch(&compat_token, "", metadata.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    json_response(
        patch(&collaborator_token, "", metadata.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    let selector = format!("?actor_agent_id={agent}");
    json_response(
        patch(&owner_token, &selector, metadata.clone()),
        StatusCode::NOT_FOUND,
    )
    .await;
    let authorized = json_response(
        patch(&collaborator_token, &selector, metadata.clone()),
        StatusCode::OK,
    )
    .await;
    let lock3 = lock2 + 1;
    assert_eq!(authorized["revision"], r2);
    assert_eq!(authorized["lock_version"], lock3);
    assert_eq!(authorized["title"], metadata["title"]);
    assert_eq!(authorized["metadata"]["origin"], "synthetic");
    assert_eq!(authorized["metadata"]["topic"], "science");
    json_response(
        patch(&owner_token, "", json!({"metadata":{"topic":"stale"},"expected_lock_version":lock2})),
        StatusCode::CONFLICT,
    )
    .await;
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND agent_id=$2")
        .bind(share)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    json_response(patch(&collaborator_token, &selector, json!({
        "title":"Denied after revocation","expected_revision":r2,"expected_lock_version":lock3
    })), StatusCode::FORBIDDEN).await;

    // The existing timer owns revision publication. Accelerate only the
    // synthetic timer, and prove that running the worker twice is harmless.
    let history = json_response(get("/content-revisions"), StatusCode::OK).await;
    assert_eq!(history["total"], 1);
    seal(&pool, id).await;
    super::super::drain_for_test(&pool).await;
    let sealed = json_response(get("/content-revisions"), StatusCode::OK).await;
    assert_eq!(sealed["total"], 2);
    assert_eq!(sealed["items"][0]["revision"], r2);
    assert_eq!(sealed["items"][0]["author_user_id"], owner);
    let revision = json_response(get(&format!("/content-revisions/{r2}")), StatusCode::OK).await;
    assert_eq!(revision["payload"]["text"], source);
    assert_eq!(revision["content_hash"], saved["content_hash"]);
    let budget: i32 = sqlx::query_scalar(
        "SELECT writes FROM public.dataset_write_budgets WHERE dataset_id=$1 AND user_id=$2",
    )
    .bind(id)
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        budget, 1,
        "stale and unchanged requests do not spend a write"
    );
    assert_eq!(
        json_response(get(""), StatusCode::OK).await["item"]["lock_version"],
        lock3
    );
    server.abort();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_document_native_data_restore_preserves_state_and_seals_a_forward_revision() {
    let (pool, client, base, server) = api().await;
    let (owner, owner_token) = user(&pool, &["DOCUMENT_EDIT"]).await;
    let (reader, reader_token) = user(&pool, &["DOCUMENT_EDIT"]).await;
    let initial = create_data(&client, &base, owner, &owner_token).await;
    let id = Uuid::parse_str(initial["id"].as_str().unwrap()).unwrap();
    let url = format!("{base}/{id}");
    let edit = |version: i32, source: &str, title: &str| {
        client
            .patch(&url)
            .bearer_auth(&owner_token)
            .header("X-Editorial-Profile-Version", "1")
            .header("content-type", "application/json")
            .body(
                json!({"expected_revision":version,"payload":{"text":source},
                        "title":title,"keywords":[title]})
                .to_string(),
            )
    };
    let restore = |token: &str, revision: i32, expected: i32| {
        client
            .post(format!("{url}/content-revisions/{revision}/restore"))
            .bearer_auth(token)
            .header("content-type", "application/json")
            .body(json!({"expected_revision":expected}).to_string())
    };
    let historical = " \r\n {\"é\": 9999999999999999999999999999999999}\r\n";
    let current = r#"[{"current":true}]"#;
    assert_eq!(
        json_response(edit(1, historical, "Historical title"), StatusCode::OK).await["revision"],
        2
    );
    seal(&pool, id).await;
    let edited = json_response(edit(2, current, "Current title"), StatusCode::OK).await;
    assert_eq!(edited["revision"], 3);
    // Current bytes are readable, but the live slot is not a restorable checkpoint.
    json_response(restore(&owner_token, 3, 3), StatusCode::NOT_FOUND).await;
    seal(&pool, id).await;

    // Replay the marker shape of a historical Work-generated content version.
    // The common history predicate must still treat it as a valid checkpoint.
    let work: Uuid = sqlx::query_scalar(
        "INSERT INTO public.work(id,label,ai,cost)
         VALUES(gen_random_uuid(),'Synthetic archived Data',false,0) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.document_revisions SET document_content_version=NULL,work_id=$2
         WHERE document_id=$1 AND revision=2",
    )
    .bind(id)
    .bind(work)
    .execute(&pool)
    .await
    .unwrap();
    let share: Uuid = sqlx::query_scalar(
        "UPDATE public.documents SET metadata=jsonb_build_object('document_path','Current folder'),
           summary_content='Current summary' WHERE id=$1 RETURNING share_id",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
         VALUES(gen_random_uuid(),$1,$2,false)",
    )
    .bind(share)
    .bind(reader)
    .execute(&pool)
    .await
    .unwrap();

    let conserved = || {
        sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('title',d.title,'metadata',d.metadata,'owner_agent_id',d.owner_agent_id,
             'owner_user_id',d.owner_user_id,'keywords',d.keywords,'summary',d.summary_content,
             'grants',(SELECT jsonb_agg(to_jsonb(g) ORDER BY g.id) FROM public.share_grants g WHERE g.share_id=d.share_id),
             'history',(SELECT jsonb_agg(to_jsonb(r) ORDER BY r.revision)
                FROM public.document_revisions r WHERE r.document_id=d.id AND r.revision<=3))
         FROM public.documents d WHERE d.id=$1",
    ).bind(id).fetch_one(&pool)
    };
    let before = conserved().await.unwrap();
    json_response(restore(&reader_token, 2, 3), StatusCode::NOT_FOUND).await;
    json_response(restore(&owner_token, 300, 3), StatusCode::NOT_FOUND).await;
    json_response(restore(&owner_token, 2, 2), StatusCode::CONFLICT).await;

    let (first, second) = tokio::join!(
        restore(&owner_token, 2, 3).send(),
        restore(&owner_token, 2, 3).send(),
    );
    let mut replies = [first.unwrap(), second.unwrap()];
    replies.sort_by_key(|response| response.status().as_u16());
    let [success, conflict] = replies;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(success.status(), StatusCode::OK);
    let restored: Value = serde_json::from_str(&success.text().await.unwrap()).unwrap();
    assert_eq!(restored["revision"], 4);
    assert_eq!(
        restored["lock_version"],
        edited["lock_version"].as_i64().unwrap() + 1
    );
    assert_eq!(restored["primary_url"], format!("data://{id}"));
    assert_eq!(restored["title"], "Current title");
    assert_eq!(restored["keywords"], json!(["Current title"]));
    assert_eq!(restored["metadata"]["document_path"], "Current folder");
    assert_eq!(
        restored["content_hash"],
        hex::encode(Sha256::digest(historical))
    );
    assert_eq!(
        json_response(restore(&owner_token, 2, 4), StatusCode::OK).await,
        restored,
        "restoring already-current bytes is a no-op"
    );
    assert_eq!(conserved().await.unwrap(), before);
    let bytes = client
        .get(format!("{url}/source"))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), historical.as_bytes());
    json_response(
        client
            .get(format!("{url}/content-revisions/4"))
            .bearer_auth(&owner_token),
        StatusCode::NOT_FOUND,
    )
    .await;
    seal(&pool, id).await;
    let reopened = json_response(
        client
            .get(format!("{url}/content-revisions/4"))
            .bearer_auth(&owner_token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(reopened["payload"]["text"], historical);
    assert_eq!(reopened["author_user_id"], owner);
    assert_eq!(conserved().await.unwrap(), before);
    let writes: i32 = sqlx::query_scalar(
        "SELECT writes FROM public.dataset_write_budgets WHERE dataset_id=$1 AND user_id=$2",
    )
    .bind(id)
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        writes, 3,
        "two edits and a restore share a budget; rejected/repeated writes do not charge it"
    );

    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id)
         INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,id,'data-restore-' || gen_random_uuid(),'Synthetic','Restorer' FROM title RETURNING id",
    ).bind(reader).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
         VALUES(gen_random_uuid(),$1,$2,true)",
    )
    .bind(share)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        json_response(restore(&reader_token, 3, 4), StatusCode::OK).await["revision"],
        5
    );
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT updated_by FROM public.documents WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        reader,
    );
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND agent_id=$2")
        .bind(share)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    json_response(restore(&reader_token, 2, 5), StatusCode::NOT_FOUND).await;
    assert_eq!(
        json_response(client.get(&url).bearer_auth(&owner_token), StatusCode::OK).await["item"]["payload"]
            ["text"],
        current,
        "revocation must not roll the resource back a second time"
    );
    server.abort();
}
