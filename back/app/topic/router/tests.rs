use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;

#[test]
fn references_accept_repeated_ids_and_reject_malformed_identifiers() {
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    assert_eq!(
        reference_ids(&format!("ids={first}&ids={second}&ids={first}")),
        Some(vec![first, second, first])
    );
    assert_eq!(reference_ids("extra=true"), Some(vec![]));
    assert_eq!(reference_ids("ids=not-a-uuid"), None);
    let repeated = format!("ids={first}&");
    assert_eq!(reference_ids(&repeated.repeat(500)).unwrap().len(), 500);
    assert_eq!(reference_ids(&repeated.repeat(501)), Some(vec![first; 501]));
    assert!(reference_ids(&format!("{}ids=bad-id", repeated.repeat(501))).is_none());
}

async fn user(pool: &PgPool, codes: &[&str]) -> (i32, String) {
    let identity = Uuid::new_v4();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',TRUE) RETURNING id",
    )
    .bind(format!("topic-{identity}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES ($1) RETURNING id")
        .bind(format!("topic-{identity}"))
        .fetch_one(pool)
        .await
        .unwrap();
    let privileges = sqlx::query(
        "INSERT INTO role_privileges (role_id, privilege_id)
         SELECT $1,id FROM privileges WHERE code = ANY($2)",
    )
    .bind(role)
    .bind(codes)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(privileges.rows_affected(), codes.len() as u64);
    sqlx::query("INSERT INTO assignments (user_id, role_id, is_default) VALUES ($1,$2,TRUE)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO user_tokens(user_id, token_encrypted, token_hash, enabled)
         VALUES ($1,'synthetic',$2,TRUE)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (user, token)
}

async fn get(client: &Client, url: &str, bearer: Option<&str>) -> (StatusCode, Value) {
    let mut request = client.get(url);
    if let Some(bearer) = bearer {
        request = request.bearer_auth(bearer);
    }
    let response = request.send().await.unwrap();
    let code = response.status();
    let body = response.text().await.unwrap();
    (
        code,
        serde_json::from_str(&body).unwrap_or(Value::String(body)),
    )
}

async fn write(
    client: &Client,
    method: Method,
    url: &str,
    bearer: &str,
    data: &Value,
) -> (StatusCode, Value) {
    let response = client
        .request(method, url)
        .bearer_auth(bearer)
        .header("content-type", "application/json")
        .body(data.to_string())
        .send()
        .await
        .unwrap();
    let code = response.status();
    let body = response.text().await.unwrap();
    (
        code,
        serde_json::from_str(&body).unwrap_or(Value::String(body)),
    )
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_topic_writes_require_global_scope_and_update_only_the_canonical_projection() {
    async fn next_notice(notices: &mut sqlx::postgres::PgListener) -> Value {
        let event = tokio::time::timeout(std::time::Duration::from_secs(3), notices.recv())
            .await
            .unwrap()
            .unwrap();
        serde_json::from_str(event.payload()).unwrap()
    }

    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (author, editor) = user(
        &pool,
        &[
            "TOPIC_EDIT",
            "AGENT_MANAGE_ALL",
            "DOCUMENT_EDIT",
            "DATASET_EDIT",
        ],
    )
    .await;
    let (_, scoped_editor) = user(&pool, &["TOPIC_EDIT"]).await;
    let (_, global_reader) = user(&pool, &["TOPIC_ACCESS", "AGENT_MANAGE_ALL"]).await;
    sqlx::query("UPDATE users SET language='fr' WHERE id=$1")
        .bind(author)
        .execute(&pool)
        .await
        .unwrap();

    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let app = routes(false).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let prefix = format!("http://{}/api/topics", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let draft = json!({
        "title":"  Documentation synthétique ", "description":"Usage <exemple>",
        "keywords":[" norme ","norme", " "]
    });
    for token in [&scoped_editor, &global_reader] {
        assert_eq!(
            write(&client, Method::POST, &prefix, token, &draft).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let mut notices = sqlx::postgres::PgListener::connect_with(&pool).await.unwrap();
    notices.listen("galaris_realtime").await.unwrap();
    let (status, created) = write(&client, Method::POST, &prefix, &editor, &draft).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id: Uuid = serde_json::from_value(created["id"].clone()).unwrap();
    let item: Uuid = serde_json::from_value(created["memory_item_id"].clone()).unwrap();
    let (text, ownerless, kind, source, rev): (String, bool, String, String, i32) = sqlx::query_as(
        "SELECT content, owner_agent_id IS NULL AND owner_user_id IS NULL, managed_source_kind,
                managed_source_ref, revision
         FROM memory_items WHERE id=$1 AND topic_id=$2 AND read_only AND source_managed",
    )
    .bind(item)
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        text.contains("Usage &lt;exemple&gt;") && text.contains("Mots-clés: norme"),
        "{text}"
    );
    assert!(ownerless);
    assert_eq!(kind, "topic");
    assert_eq!(source, format!("topic:{id}"));
    assert_eq!(rev, 1);

    let uri = format!("{prefix}/{id}");
    let timeout = std::time::Duration::from_millis(150);
    // Creation wakes the indexer without publishing a client update.
    let index = json!({"name":"memory.index","room":null,"data":null});
    assert_eq!(next_notice(&mut notices).await, index);
    assert!(tokio::time::timeout(timeout, notices.recv()).await.is_err());
    let updated_draft = json!({"title":"Nouvelle version", "revision":created["revision"]});
    let (status, updated) = write(&client, Method::PUT, &uri, &editor, &updated_draft).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["memory_item_id"], json!(item));
    assert_eq!(
        updated["revision"].as_i64().unwrap(),
        created["revision"].as_i64().unwrap() + 1
    );
    let first = next_notice(&mut notices).await;
    let second = next_notice(&mut notices).await;
    let (wake, notice) = if first == index {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(wake, index);
    assert_eq!(notice, json!({"name":"memory.update","room":null,"data":{"id":item}}));
    assert_eq!(
        write(&client, Method::PUT, &uri, &editor, &updated_draft)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let unchanged = json!({"title":"Nouvelle version", "revision":updated["revision"]});
    assert_eq!(
        write(&client, Method::PUT, &uri, &editor, &unchanged)
            .await
            .1["revision"],
        updated["revision"]
    );
    // Neither the stale revision nor the unchanged write may publish again.
    assert!(tokio::time::timeout(timeout, notices.recv()).await.is_err());
    drop(notices);
    let (_, reader) = user(&pool, &["MEMORY_ACCESS"]).await;
    let policy = crate::app::realtime::POLICIES.events.iter()
        .find(|policy| policy.subject == "memory").unwrap();
    for (token, allowed) in [(&editor, false), (&reader, true)] {
        let actor = Actor::authenticate(&state, &HeaderMap::new(), token).await.unwrap();
        let event = (policy.allow)(&pool, &actor, "update", None, &notice["data"]).await.unwrap();
        assert_eq!(event.is_some(), allowed);
        if let Some(data) = event {
            assert_eq!(data["id"], json!(item));
            assert_eq!(data["revision"], 2);
            assert_eq!(data["lock_version"], 3);
            assert!(data["owner_agent_id"].is_null() && data["owner_user_id"].is_null());
        }
    }
    let history: Vec<(i32, String, String)> = sqlx::query_as(
        "SELECT revision, title, filename FROM memory_revisions WHERE item_id=$1 ORDER BY revision",
    )
    .bind(item)
    .fetch_all(&pool)
    .await
    .unwrap();
    let file = format!("topic-{id}.md");
    assert_eq!(
        history,
        [
            (1, "Documentation synthétique".into(), file.clone()),
            (2, "Nouvelle version".into(), file)
        ]
    );
    let source_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memory_sources s JOIN memory_items m ON m.id=s.item_id
         WHERE s.item_id=$1 AND s.source_ref=$2 AND s.content_hash=m.content_hash",
    )
    .bind(item)
    .bind(source)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source_rows, 1);
    let jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memory_automation_jobs WHERE kind='semantic_index' AND payload->>'item_id'=$1",
    ).bind(item.to_string()).fetch_one(&pool).await.unwrap();
    assert_eq!(jobs, 2);

    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles (label, gender) VALUES ($1,'N') RETURNING id")
            .bind(format!("Topic split {id}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents(user_id,title_id,first_name,last_name,code)
         VALUES($1,$2,'Synthetic','Agent',$3) RETURNING id",
    )
    .bind(author)
    .bind(title)
    .bind(format!("topic-split-{id}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let (selected, retained, contact, scope) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        "INSERT INTO memory_items(id,owner_agent_id,resource_id,content_hash,title)
         SELECT id,$2,id::text,'synthetic','Synthetic ordinary memory' FROM unnest($1::uuid[]) AS u(id)",
    ).bind(&[selected,retained,contact][..]).bind(agent).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO memory_links(id,source_item_id,target_item_id,relation_type)
         VALUES(gen_random_uuid(),$1,$2,'topic_contains'),(gen_random_uuid(),$1,$3,'topic_contains')",
    ).bind(item).bind(selected).bind(retained).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO memory_topic_contact_scopes(id,owner_agent_id,topic_item_id,contact_item_id)
         VALUES($1,$2,$3,$4)",
    )
    .bind(scope)
    .bind(agent)
    .bind(item)
    .bind(contact)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memory_topic_contact_items(id,scope_id,item_id,source_kind,source_ref)
         VALUES(gen_random_uuid(),$1,$2,'synthetic','selected'),(gen_random_uuid(),$1,$3,'synthetic','retained')",
    ).bind(scope).bind(selected).bind(retained).execute(&pool).await.unwrap();
    let split_url = format!("{uri}/split");
    let split = json!({"title":"Synthetic split","memory_item_ids":[selected,selected]});
    assert_eq!(
        write(&client, Method::POST, &split_url, &scoped_editor, &split)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let invalid_title = format!("Invalid selection {id}");
    let stale = json!({"title":invalid_title,"memory_item_ids":[selected,contact]});
    let (status, failed) = write(&client, Method::POST, &split_url, &editor, &stale).await;
    assert_eq!(status, StatusCode::CONFLICT, "{failed}");
    let leftovers: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM topics WHERE title=$1),
                (SELECT count(*) FROM memory_links WHERE source_item_id=$2)",
    )
    .bind(&invalid_title)
    .bind(item)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leftovers, (0, 2));
    let (status, moved) = write(&client, Method::POST, &split_url, &editor, &split).await;
    assert_eq!(status, StatusCode::CREATED, "{moved}");
    assert_eq!(moved["moved_memory_links"], 1);
    assert_eq!(moved["reassigned_work_items"], 0);
    let target: Uuid = serde_json::from_value(moved["topic"]["id"].clone()).unwrap();
    let target_item: Uuid =
        serde_json::from_value(moved["topic"]["memory_item_id"].clone()).unwrap();
    let membership = |pool: PgPool| async move {
        sqlx::query_as::<_, (Uuid, Uuid, i32, Uuid)>(
            "SELECT edge.source_item_id,s.topic_item_id,s.owner_agent_id,s.contact_item_id
             FROM memory_links edge JOIN memory_topic_contact_items m ON m.item_id=edge.target_item_id
             JOIN memory_topic_contact_scopes s ON s.id=m.scope_id WHERE edge.target_item_id=$1",
        )
        .bind(selected)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(
        membership(pool.clone()).await,
        (target_item, target_item, agent, contact)
    );
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO work(id,label,ai,cost,topic_id) VALUES($1,'Synthetic work',FALSE,0,$2)",
    )
    .bind(work)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let historical = Uuid::new_v4();
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document')")
        .bind(historical)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO documents(id,topic_id,title,provider_code,resource_id,content_hash,share_id,share_kind,
            content,owner_user_id,deleted_at)
         VALUES($1,$2,'Historical detail','native',$1::uuid::text,'synthetic',$1,'document','<p>Text</p>',$3,now())",
    ).bind(historical).bind(id).bind(author).execute(&pool).await.unwrap();
    let merge_url = format!("{uri}/merge");
    let (status, merged) = write(
        &client,
        Method::POST,
        &merge_url,
        &editor,
        &json!({"target_topic_id":target}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert_eq!(merged["topic"]["id"], json!(target));
    assert_eq!(merged["moved_memory_links"], 1);
    assert_eq!(merged["reassigned_work_items"], 1);
    assert_eq!(
        get(&client, &uri, Some(&editor)).await.0,
        StatusCode::NOT_FOUND
    );
    let state: (i64, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM memory_items WHERE id=$1),
                (SELECT topic_id FROM work WHERE id=$2),
                (SELECT topic_id FROM documents WHERE id=$3)",
    )
    .bind(item)
    .bind(work)
    .bind(historical)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, (0, Some(target), Some(target)));
    let mut identities = [Uuid::new_v4(), Uuid::new_v4()];
    identities.sort_unstable();
    let [doc_b, doc_a] = identities;
    let legacy_data = Uuid::new_v4();
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES($1,'document'),($2,'document'),($3,'dataset')")
        .bind(doc_a).bind(doc_b).bind(legacy_data).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO documents(id,title,provider_code,resource_id,content_hash,share_id,share_kind,content,owner_user_id,keywords)
         SELECT id,'Synthetic written document','native',id::text,'synthetic',id,'document','<p>Text</p>',$3,'[\"Straße\",\"Keep\"]'
         FROM (VALUES($1::uuid),($2::uuid)) AS source(id)",
    ).bind(doc_a).bind(doc_b).bind(author).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO datasets(id,title,content,share_id,share_kind,owner_user_id)
         VALUES($1,'Synthetic Data','{}',$1,'dataset',$2)",
    )
    .bind(legacy_data)
    .bind(author)
    .execute(&pool)
    .await
    .unwrap();
    let a_url = format!("{prefix}/resources/document/{doc_a}");
    let b_url = format!("{prefix}/documents/{doc_b}/classification");
    let legacy_url = format!("{prefix}/resources/dataset/{legacy_data}");
    let data = json!({"topic_id":target,"expected_topic_id":null,"expected_lock_version":1});
    assert_eq!(
        write(&client, Method::PUT, &a_url, &scoped_editor, &data)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    // The dataset endpoint writes the same Data document as the document
    // endpoint. A leftover row in datasets alone cannot be edited.
    assert_eq!(
        write(&client, Method::PUT, &legacy_url, &editor, &data).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        write(&client, Method::PUT, &a_url, &editor, &json!({"topic_id":target,"expected_lock_version":1})).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let canonical = Uuid::new_v4();
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES ($1,'document')")
        .bind(canonical).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO documents(id,title,provider_code,resource_id,content_hash,share_id,share_kind,
             content,owner_user_id,document_format,media_type,content_profile_version)
         VALUES($1,'Synthetic Data','native',$1::uuid::text,'synthetic',$1,'document','{}',$2,'data','application/json',NULL)"
    ).bind(canonical).bind(author).execute(&pool).await.unwrap();
    let data_url = format!("{prefix}/resources/document/{canonical}");
    for url in [&a_url, &data_url] {
        let (status, assigned) = write(&client, Method::PUT, url, &editor, &data).await;
        assert_eq!(status, StatusCode::OK, "{assigned}");
        assert_eq!(assigned, json!({"topic_id":target,"lock_version":2}));
        assert_eq!(
            write(&client, Method::PUT, url, &editor, &data).await.0,
            StatusCode::CONFLICT
        );
    }

    let dataset_url = format!("{prefix}/resources/dataset/{canonical}");
    let update = json!({"topic_id":target,"expected_topic_id":target,"expected_lock_version":2});
    let (status, assigned) = write(&client, Method::PUT, &dataset_url, &editor, &update).await;
    assert_eq!(status, StatusCode::OK, "{assigned}");
    assert_eq!(assigned["lock_version"], 3);
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM documents WHERE id IN ($1,$2) AND updated_at IS NOT NULL AND updated_by=$3"
    ).bind(canonical).bind(doc_a).bind(author).fetch_one(&pool).await.unwrap();
    assert_eq!(audited, 2);

    let tracked = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO goals(id,agent_id,title,description,tracking_document_id)
         VALUES($1,$2,'Synthetic Goal','',$3)"
    ).bind(tracked).bind(agent).bind(doc_b).execute(&pool).await.unwrap();
    let batch_url = format!("{prefix}/documents/classification-batch");
    let failed_batch = json!({"documents":[
        {"id":doc_b,"topic_id":target,"expected_topic_id":null,"expected_lock_version":1,"keyword":"Batch"},
        {"id":doc_a,"topic_id":target,"expected_topic_id":target,"expected_lock_version":1}
    ]});
    let (status, rejected) = write(&client, Method::POST, &batch_url, &editor, &failed_batch).await;
    assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
    let move_b = json!({
        "topic_id":target,"expected_topic_id":null,"expected_lock_version":1,
        "source_keyword":"STRASSE","keyword":"Moved"
    });
    let (status, classified) = write(&client, Method::PUT, &b_url, &editor, &move_b).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{classified}");
    // The aborted batch leaves no observer effects. The successful move
    // advances the linked Goal once and schedules both Document actions.
    let observers: (i32, i64, i64) = sqlx::query_as(
        "SELECT g.revision,
            (SELECT count(*) FROM memory_automation_jobs
             WHERE kind='document_projection' AND payload->>'identity'=$2),
            (SELECT count(*) FROM memory_automation_jobs
             WHERE kind='source_projection' AND payload->>'source_id'=g.id::text)
         FROM goals g WHERE g.id=$1"
    ).bind(tracked).bind(doc_b.to_string()).fetch_one(&pool).await.unwrap();
    assert_eq!(observers, (2, 2, 1));
    let updated_b: (Option<Uuid>, i32, Value, Value) = sqlx::query_as(
        "SELECT topic_id,lock_version,keywords,metadata->'topic_assignment'
         FROM documents WHERE id=$1",
    )
    .bind(doc_b)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        updated_b,
        (
            Some(target),
            2,
            json!(["Keep", "Moved"]),
            json!({"origin":"manual","topic_id":target})
        )
    );
    let target_url = format!("{prefix}/{target}");
    assert_eq!(
        write(
            &client,
            Method::DELETE,
            &target_url,
            &global_reader,
            &Value::Null
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    // This server has no cleanup worker. A legacy payload must leave both
    // the Topic and its dependents untouched, even after reassignment began.
    sqlx::query("UPDATE memory_items SET content=NULL WHERE id=$1")
        .bind(target_item)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        write(&client, Method::DELETE, &target_url, &editor, &Value::Null).await.0,
        StatusCode::CONFLICT
    );
    let unchanged: Uuid = sqlx::query_scalar("SELECT topic_id FROM work WHERE id=$1")
        .bind(work)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(unchanged, target);
    sqlx::query(
        "UPDATE memory_items m SET content=r.content FROM memory_revisions r
         WHERE m.id=$1 AND r.item_id=m.id AND r.revision=m.revision",
    )
    .bind(target_item)
    .execute(&pool)
    .await
    .unwrap();
    let (status, deleted) =
        write(&client, Method::DELETE, &target_url, &editor, &Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{deleted}");
    assert_eq!(
        get(&client, &target_url, Some(&editor)).await.0,
        StatusCode::NOT_FOUND
    );
    let state: (i64, Option<Uuid>, Option<Uuid>, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM memory_items WHERE id=$1),
                (SELECT topic_id FROM work WHERE id=$2),
                (SELECT topic_id FROM documents WHERE id=$3),
                (SELECT count(*) FROM memory_items WHERE id=ANY($4) AND owner_agent_id=$5)",
    )
    .bind(target_item)
    .bind(work)
    .bind(historical)
    .bind(&[selected, retained, contact][..])
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, (0, None, None, 3));
    server.abort();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_topic_read_separates_badge_and_dossier_grants_and_limits_room_to_managers() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (owner, editor) = user(
        &pool,
        &[
            "TOPIC_EDIT",
            "DOCUMENT_ACCESS",
            "WORK_ACCESS",
            "CONVERSATION_ACCESS",
        ],
    )
    .await;
    let (other_user, other_reader) = user(&pool, &["TOPIC_ACCESS"]).await;
    let (_, global_reader) = user(&pool, &["TOPIC_ACCESS", "AGENT_MANAGE_ALL"]).await;
    let (_, work_monitor) = user(&pool, &["WORK_ACCESS"]).await;
    let (_, no_grant) = user(&pool, &[]).await;

    let code = Uuid::new_v4().simple().to_string();
    let keyword = format!("Strauß-{code}");
    let second_keyword = format!("Straße-{code}");
    let removed_keyword = format!("removed-{code}");
    let (first, second, removed) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO topics(id,title,description,keywords,deleted_at,updated_at) VALUES
          ($1,'A Synthetic Topic','Synthetic description',$4,NULL,now()),
          ($2,'Second Synthetic Topic','',$5,NULL,NULL),
          ($3,'Removed Synthetic Topic','',$6,now(),NULL)",
    )
    .bind(first)
    .bind(second)
    .bind(removed)
    .bind(sqlx::types::Json(json!([format!(" {keyword} "), "  "])))
    .bind(sqlx::types::Json(json!([keyword, second_keyword])))
    .bind(sqlx::types::Json(json!([removed_keyword])))
    .execute(&pool)
    .await
    .unwrap();

    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles (label, gender) VALUES ($1,'N') RETURNING id")
            .bind(format!("Topic {code}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents (user_id,title_id,first_name,last_name,code)
         VALUES ($1,$2,'Synthetic','Agent',$3) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("topic-{code}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO services (code,label,description,connection_schema)
         VALUES ($1,'Topic test','','{}') RETURNING id",
    )
    .bind(format!("topic-{code}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections (service_id,agent_id,active) VALUES ($1,$2,TRUE) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let room = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,conversation_type,topic_id)
         VALUES ($1,$2,'exact-room','Room','text',$3)",
    )
    .bind(room)
    .bind(connection)
    .bind(first)
    .execute(&pool)
    .await
    .unwrap();
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO work(id,label,ai,cost,topic_id,messenger_connection_id,agent_id,message_group_id)
         VALUES ($1,'Synthetic Work',TRUE,0,$2,$3,$4,'exact-room')",
    )
    .bind(work)
    .bind(second)
    .bind(connection)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messenger_messages
         (id,connection_id,platform,remote_message_id,direction,messenger_room_id,room_id,topic_id)
         VALUES ($1,$3,'internal','synthetic-first','inbound',$4,'exact-room',$5),
                ($2,$3,'internal','synthetic-removed','inbound',$4,'exact-room',$6)",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(connection)
    .bind(room)
    .bind(first)
    .bind(removed)
    .execute(&pool)
    .await
    .unwrap();
    let app = routes(false).with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let prefix = format!("http://{}/api/topics", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let detail = format!("{prefix}/{first}");
    for path in [
        format!("{prefix}?skip=invalid"),
        format!("{prefix}/conversation?room_id=missing-connection"),
        format!("{detail}/content?limit=invalid"),
    ] {
        let (status, error) = get(&client, &path, Some(&editor)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(error.get("detail").is_some());
    }
    let memories = format!("{detail}/memories");
    assert_eq!(get(&client, &memories, Some(&other_reader)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(get(&client, &memories, Some(&editor)).await, (StatusCode::OK, json!([])));
    let before = get(&client, &detail, Some(&editor)).await.1;
    assert!(before["memory_item_id"].is_null());
    let (_, memory_editor) = user(&pool, &["TOPIC_EDIT", "MEMORY_ACCESS"]).await;
    let (a, b) = tokio::join!(
        get(&client, &memories, Some(&memory_editor)),
        get(&client, &memories, Some(&memory_editor)),
    );
    assert_eq!(a, (StatusCode::OK, json!([])));
    assert_eq!(a, b);
    let after = get(&client, &detail, Some(&editor)).await.1;
    assert!(after["memory_item_id"].is_string());
    assert_eq!(after["revision"], before["revision"].as_i64().unwrap() + 1);
    assert_eq!(
        client.delete(&detail).bearer_auth(&editor).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for request in [
        client.post(&prefix).header("content-type", "application/json").body("{"),
        client.put(&detail).header("content-type", "text/plain").body("{}"),
    ] {
        let response = request.bearer_auth(&editor).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(
        get(&client, &detail, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&client, &detail, Some(&work_monitor)).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, data) = get(&client, &detail, Some(&other_reader)).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert_eq!(data["description"], "Synthetic description");
    assert_eq!(data["keywords"], json!([format!(" {keyword} "), "  "]));
    assert_eq!(
        get(&client, &format!("{prefix}/{removed}"), Some(&editor))
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    let refs = format!("{prefix}/refs?ids={second}&ids={first}&ids={first}&ids={removed}");
    assert_eq!(
        get(&client, &refs, Some(&no_grant)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&client, &refs, Some(&work_monitor)).await,
        (
            StatusCode::OK,
            json!([
                {"id": first, "title": "A Synthetic Topic"},
                {"id": second, "title": "Second Synthetic Topic"},
            ])
        )
    );
    let (status, keywords) = get(&client, &format!("{prefix}/keywords"), Some(&editor)).await;
    assert_eq!(status, StatusCode::OK, "{keywords}");
    let relevant: Vec<_> = keywords
        .as_array()
        .unwrap()
        .iter()
        .filter(|value| value.as_str().unwrap_or_default().ends_with(&code))
        .cloned()
        .collect();
    assert_eq!(relevant, [json!(second_keyword), json!(keyword)]);
    let conversation =
        format!("{prefix}/conversation?connection_id={connection}&room_id=exact-room");
    assert_eq!(
        get(&client, &conversation, Some(&other_reader)).await.0,
        StatusCode::NOT_FOUND
    );
    for token in [&editor, &global_reader] {
        let (status, rows) = get(&client, &conversation, Some(token)).await;
        assert_eq!(status, StatusCode::OK, "{rows}");
        let ids: Vec<_> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect();
        assert_eq!(ids, [json!(first), json!(second)]);
    }

    let (document, dataset) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO share_configs(id,resource_kind) VALUES ($1,'document'),($2,'dataset')",
    )
    .bind(document)
    .bind(dataset)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO documents
           (id, topic_id, title, provider_code, resource_id, content_hash, share_id, share_kind, content, owner_user_id, keywords)
         VALUES ($1,$2,'Synthetic classified document','native',$1::uuid::text,'synthetic',$1,'document','<p>Text</p>',$3,'[\"fixture\"]')",
    ).bind(document).bind(first).bind(owner).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO datasets(id, topic_id, title, content, share_id, share_kind, owner_user_id)
         VALUES ($1,$2,'Synthetic classified data','{}',$1,'dataset',$3)",
    )
    .bind(dataset)
    .bind(first)
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    let page_url = format!("{prefix}?q=A+Synthetic+Topic&limit=1");
    let (status, page) = get(&client, &page_url, Some(&editor)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(
        page["items"][0]["documents"],
        json!([{"id":document,"title":"Synthetic classified document","filename":null}])
    );
    assert_eq!(
        page["items"][0]["datasets"],
        json!([{"id":dataset,"title":"Synthetic classified data"}])
    );
    for token in [&other_reader, &global_reader] {
        let (status, page) = get(&client, &page_url, Some(token)).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["items"][0]["documents"], json!([]));
        assert_eq!(page["items"][0]["datasets"], json!([]));
    }
    // Data documents are classified in the library alongside Text documents.
    // A legacy dataset with the same classification must not appear there.
    let data_document = Uuid::new_v4();
    sqlx::query("INSERT INTO share_configs(id,resource_kind) VALUES ($1,'document')")
        .bind(data_document)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO documents
           (id, topic_id, title, provider_code, resource_id, content_hash, share_id, share_kind,
            content, owner_user_id, keywords, document_format, content_type, media_type, content_profile_version)
         VALUES ($1,$2,'Private data','native',$1::uuid::text,'synthetic',$1,'document',
                 '{}',$3,'[]','data','text','application/json',NULL)",
    )
    .bind(data_document)
    .bind(first)
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    let library_url = format!("{prefix}/document-library");
    assert_eq!(
        get(&client, &library_url, Some(&other_reader)).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(&client, &library_url, Some(&editor)).await,
        (
            StatusCode::OK,
            json!([{"id":first,"title":"A Synthetic Topic","keywords":["fixture"],"document_count":2,"without_keywords_count":1}])
        )
    );
    let (_, document_reader) = user(&pool, &["DOCUMENT_ACCESS"]).await;
    assert_eq!(
        get(&client, &library_url, Some(&document_reader)).await,
        (StatusCode::OK, json!([]))
    );

    let round = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO conversation_rounds(id,room_id,topic_id,effective_objective)
         VALUES($1,$2,$3,'Synthetic preview')",
    )
    .bind(round)
    .bind(room)
    .bind(second)
    .execute(&pool)
    .await
    .unwrap();
    let content_url = format!("{prefix}/{second}/content?limit=1");
    let (status, data) = get(&client, &content_url, Some(&editor)).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert_eq!(data["summary"]["rooms"], 1);
    assert_eq!(data["summary"]["work_items"], 1);
    assert_eq!(data["summary"]["conversation_rounds"], 1);
    assert_eq!(data["rooms"][0]["id"], json!(room));
    assert_eq!(data["work_items"][0]["id"], json!(work));
    assert_eq!(data["conversation_rounds"][0]["id"], json!(round));
    assert_eq!(
        data["conversation_rounds"][0]["preview"],
        "Synthetic preview"
    );
    let (status, data) = get(&client, &content_url, Some(&global_reader)).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    for section in [
        "rooms",
        "work_items",
        "conversation_rounds",
        "voice_turns",
        "memories",
        "documents",
        "datasets",
    ] {
        assert_eq!(data["summary"][section], 0, "{section}: {data}");
        assert_eq!(data[section], json!([]), "{section}: {data}");
    }
    // At PARIS boundaries the previous month's cost must not leak into April.
    sqlx::query(
        "INSERT INTO llm_calls
           (id,work_id,provider_name,requested_model,effective_model,status,stream,
            request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
            input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,
            reasoning_tokens,inference_cost,started_at,duration,created_at,updated_at)
         SELECT id,$3,'synthetic','model','model','finished',FALSE,'[]','','','','','[]','{}',
            1,1,2,0,0,0,cost,started_at,1,now(),now()
         FROM (VALUES ($1::uuid,0.125,'2026-03-31T22:00:00Z'::timestamptz),
                      ($2::uuid,1.0,'2026-03-31T21:59:59Z'::timestamptz)) AS seed(id,cost,started_at)",
    )
    .bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(work).execute(&pool).await.unwrap();
    let team: i32 =
        sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES ('Synthetic team') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(agent)
        .bind(team)
        .execute(&pool)
        .await
        .unwrap();

    use super::super::catalogue::{Month, Scope, page as catalogue_page};
    let now = "2026-05-01T04:00:00Z".parse().unwrap();
    let mut db = pool.acquire().await.unwrap();
    for (user, global, should_see) in [
        (owner, false, true),
        (other_user, false, false),
        (other_user, true, true),
    ] {
        let results = serde_json::to_value(
            catalogue_page(
                &mut db,
                Scope { user, global },
                None,
                Month::select(Some("2026-04"), now, chrono_tz::Europe::Paris).unwrap(),
                Some("Second Synthetic Topic"),
                0,
                500,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(results["total"], 1, "{results}");
        let entry = &results["items"][0];
        assert_eq!(entry["id"], json!(second));
        assert_eq!(entry["llm_calls"], if should_see { 1 } else { 0 });
        assert_eq!(
            entry["inference_cost"].as_f64(),
            Some(if should_see { 0.125 } else { 0.0 })
        );
        assert_eq!(
            entry["teams"],
            if should_see {
                json!([{"id":team,"name":"Synthetic team"}])
            } else {
                json!([])
            }
        );
        assert_eq!(
            results["available_months"]
                .as_array()
                .unwrap()
                .contains(&json!("2026-03")),
            should_see
        );
    }
    server.abort();
}
