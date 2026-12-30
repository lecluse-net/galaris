use std::time::Duration;

use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use super::*;

#[path = "postgres/organization.rs"]
mod organization;
#[path = "postgres/sharing.rs"]
mod sharing;
#[path = "postgres/usages.rs"]
mod usages;

pub(super) async fn user(pool: &PgPool, grants: &[&str]) -> (i32, String) {
    let nonce = Uuid::new_v4().simple().to_string();
    let id = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("dataset-{nonce}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("dataset-{nonce}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(grants)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_synthetic_dataset_{nonce}");
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic Dataset','synthetic',$2,true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(&token)))
    .execute(pool)
    .await
    .unwrap();
    (id, token)
}

pub(super) async fn value(reply: reqwest::Response, status: StatusCode) -> Value {
    let code = reply.status();
    let body = reply.text().await.unwrap();
    assert_eq!(code, status, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_dataset_legacy_http_mutates_the_document_and_seals_only_quiet_revisions() {
    crate::core::tls::install_default();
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
    let (owner, owner_token) = user(&pool, &["DATASET_EDIT", "DOCUMENT_ACCESS"]).await;
    let (reader, reader_token) = user(&pool, &["DATASET_EDIT"]).await;
    let (_, unprivileged_token) = user(&pool, &[]).await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api", listener.local_addr().unwrap());
    let app = crate::app::document::routes()
        .merge(routes())
        .with_state(AppState {
            pool: pool.clone(),
            secure_cookies: false,
            encryption: None,
            shutdown: CancellationToken::new(),
        });
    let listener_task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let post = |path: &str, body: Value| {
        client
            .post(format!("{url}{path}"))
            .bearer_auth(&owner_token)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let distinct = format!("datasetcollection{}", Uuid::new_v4().simple());
    let title = format!("Z Synthetic data {distinct}");
    let source = " \r\n { \"é\": 9999999999999999999999999999999999 }\r\n";
    let created = value(
        post(
            "/datasets",
            json!({"title":format!(" {title} "),"content":source}),
        )
        .send()
        .await
        .unwrap(),
        StatusCode::OK,
    )
    .await;
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    assert_eq!(created["uri"], format!("data://{id}"));
    assert_eq!(created["title"], title);
    assert_eq!(created["content"], source);
    assert_eq!(created["size"], source.len());
    assert_eq!(created["owner_user_id"], owner);
    assert_eq!(created["revision"], 1);
    assert_eq!(created["lock_version"], 1);
    assert_eq!(created["can_manage"], true);
    let fingerprint: String = sqlx::query_scalar(
        "SELECT creation_fingerprint FROM public.documents WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        fingerprint,
        hex::encode(Sha256::digest(format!(
            r#"{{"content":{},"metadata":{{}},"owner_agent":null,"owner_user":{owner},"title":"{title}"}}"#,
            json!(source)
        )))
    );
    assert_eq!(
        post("/datasets", json!({"title":"Unmanaged","owner_agent_id":2147483647}))
            .send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let legacy_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.datasets WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        legacy_rows, 0,
        "a compat write must not create parallel legacy state"
    );
    let base = format!("{url}/datasets/{id}");
    let canonical = client
        .get(format!("{url}/documents/{id}/source"))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(canonical.status(), StatusCode::OK);
    assert_eq!(canonical.text().await.unwrap(), source);
    assert_eq!(
        client.get(&base).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&base)
            .bearer_auth(&unprivileged_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .get(&base)
            .bearer_auth(&reader_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    let grant = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write)
        SELECT $1,share_id,$2,false FROM public.documents WHERE id=$3",
    )
    .bind(grant)
    .bind(reader)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let visible = value(
        client
            .get(&base)
            .bearer_auth(&reader_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(visible["can_write"], false);
    assert_eq!(visible["can_delete"], false);
    assert_eq!(visible["content"], source);

    // Classification and ACL are independent. An old personal placement of
    // a now-private Dataset must not leak its metadata or inflate the count.
    let private = value(
        post("/datasets", json!({"title":format!("A {distinct}")}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    let private_id = Uuid::parse_str(private["id"].as_str().unwrap()).unwrap();
    let tag = Uuid::new_v4();
    sqlx::query("INSERT INTO public.dataset_tags(id,user_id,name,position) VALUES($1,$2,'Synthetic Dataset',0)")
        .bind(tag).bind(reader).execute(&pool).await.unwrap();
    for (doc, position) in [(private_id, 0), (id, 1)] {
        sqlx::query("INSERT INTO public.dataset_tag_assignments(id,dataset_id,tag_id,position) VALUES($1,$2,$3,$4)")
            .bind(Uuid::new_v4()).bind(doc).bind(tag).bind(position).execute(&pool).await.unwrap();
    }
    let page_url = format!(
        "{url}/datasets?tag_id={tag}&q={distinct}&classification=classified&sort_by=position&sort_desc=false&page_size=1"
    );
    let catalog = || client.get(&page_url).bearer_auth(&reader_token);
    let page = value(catalog().send().await.unwrap(), StatusCode::OK).await;
    assert_eq!(
        page["total"], 1,
        "ACL must be applied before counting and paging"
    );
    let entry = &page["items"][0];
    assert_eq!(entry["id"], id.to_string());
    assert_eq!(entry["tag_ids"], json!([tag]));
    assert_eq!(entry["size"], source.len());
    assert_eq!(entry["checksum"], created["checksum"]);
    assert_eq!(entry["can_write"], false);
    assert!(entry.get("content").is_none());
    let second_page = value(
        client
            .get(format!("{page_url}&page=2"))
            .bearer_auth(&reader_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(second_page["total"], 1);
    assert_eq!(second_page["items"], json!([]));
    assert_eq!(
        client
            .get(&page_url)
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let all = value(
        client
            .get(format!(
                "{url}/datasets?q={distinct}&page_size=501&sort_by=title&sort_desc=false"
            ))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(all["total"], 2);
    assert_eq!(all["items"][0]["id"], private_id.to_string());
    assert_eq!(all["items"][1]["id"], id.to_string());
    let bound = "2026-01-01T00:00:00Z";
    let empty = value(
        client
            .get(format!(
                "{url}/datasets?created_from={bound}&created_until={bound}"
            ))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(empty, json!({"total":0, "items":[]}));
    let filtered = value(
        client
            .get(format!(
                "{url}/datasets?q={}&keyword={}",
                "x".repeat(501),
                "y".repeat(201)
            ))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(filtered["items"], json!([]));
    let save = |token: &str, body: Value| {
        client
            .put(format!("{base}/content"))
            .bearer_auth(token)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    assert_eq!(
        save(
            &reader_token,
            json!({"content":"null","expected_revision":1})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );
    let old = r#"{"a":1,"a":2}"#;
    assert_eq!(
        save(&owner_token, json!({"content":old,"expected_revision":1}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        save(
            &owner_token,
            json!({"content":"null","expected_revision":1,"expected_lock_version":2})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::CONFLICT
    );
    let first = value(
        save(
            &owner_token,
            json!({"content":"null","expected_revision":1,"expected_lock_version":1,
        "title":"Edited dataset", "summary_content":"Synthetic summary", "keywords":["field"]}),
        )
        .send()
        .await
        .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(first["revision"], 2);
    assert_eq!(first["lock_version"], 3);
    assert_eq!(first["summary_media_type"], "text/plain");
    assert_eq!(first["summary_content"], "Synthetic summary");
    let latest = " [true, false] ";
    let second = value(
        save(
            &owner_token,
            json!({"content":latest,"expected_revision":2,"expected_lock_version":3}),
        )
        .send()
        .await
        .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(second["revision"], 3);
    assert_eq!(second["content"], latest);
    let content_update_budget: i32 =
        sqlx::query_scalar("SELECT writes FROM public.dataset_write_budgets WHERE dataset_id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(content_update_budget, 2);
    let history_url = format!("{base}/revisions");
    let history = || client.get(&history_url).bearer_auth(&owner_token);
    let before = value(history().send().await.unwrap(), StatusCode::OK).await;
    assert_eq!(
        before["total"], 1,
        "autosaves must not publish immediately into immutable history"
    );
    sqlx::query("UPDATE public.document_automation_jobs SET available_at=clock_timestamp()-interval '1 second'
        WHERE idempotency_key=$1")
        .bind(format!("document_revision:{id}")).execute(&pool).await.unwrap();
    data::drain_for_test(&pool).await;
    data::drain_for_test(&pool).await;
    let sealed = value(history().send().await.unwrap(), StatusCode::OK).await;
    assert_eq!(sealed["total"], 2);
    assert_eq!(
        sealed["items"][0]["revision"], 3,
        "the newer quiet checkpoint replaces the old job"
    );
    assert_eq!(sealed["items"][0]["author_user_id"], owner);
    assert_eq!(sealed["items"][1]["revision"], 1);
    // Historical Python rows can predate the text-document version flag.
    sqlx::query(
        "UPDATE public.document_revisions
         SET document_content_version=NULL, created_at='2025-01-02T03:04:05.123400+00:00'
         WHERE document_id=$1 AND revision IN (1,3)",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let shared = |suffix: &str| {
        client
            .get(format!("{history_url}{suffix}"))
            .bearer_auth(&reader_token)
    };
    let page = value(
        shared("?page_size=501").send().await.unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(page["total"], 2);
    assert_eq!(
        page["items"][0]["created_at"],
        "2025-01-02T03:04:05.123400+00:00"
    );
    assert_eq!(page["items"][1]["size"], source.len());
    assert!(page["items"][0].get("content").is_none());
    assert_eq!(
        value(shared("/3").send().await.unwrap(), StatusCode::OK).await,
        json!({"revision":3,"content":latest})
    );
    for suffix in [
        "?page_size=0",
        "?page=9223372036854775807&page_size=2",
        "?page=bad",
        "/bad",
    ] {
        assert_eq!(
            shared(suffix).send().await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        client
            .get(&history_url)
            .bearer_auth(&unprivileged_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let historical = value(
        client
            .get(format!("{history_url}/1"))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(historical["content"], source);
    assert_eq!(
        post(
            &format!("/datasets/{id}/revisions/1/restore"),
            json!({"expected_revision":2}),
        )
        .send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let rollback = value(
        post(
            &format!("/datasets/{id}/revisions/1/restore"),
            json!({"expected_revision":3}),
        )
        .send()
        .await
        .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(rollback["content"], source);
    assert_eq!(rollback["revision"], 4);
    assert_eq!(rollback["title"], "Edited dataset");
    assert_eq!(rollback["keywords"], json!(["field"]));
    assert_eq!(
        sqlx::query_scalar::<_, i32>(
            "SELECT writes FROM public.dataset_write_budgets WHERE dataset_id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap(),
        3
    );
    let version = rollback["lock_version"].as_i64().unwrap();
    let metadata = |body: Value| {
        client
            .patch(&base)
            .bearer_auth(&owner_token)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let keywords = (0..101)
        .map(|i| format!("{}-{i}", "x".repeat(201)))
        .collect::<Vec<_>>();
    let summary = "s".repeat(512 * 1024 + 1);
    let frozen = value(
        metadata(json!({
            "read_only":true, "expected_lock_version":version,
            "keywords":keywords, "summary_content":summary
        }))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(frozen["can_write"], false);
    assert_eq!(frozen["keywords"], json!(keywords));
    assert_eq!(frozen["summary_content"], summary);
    assert_eq!(frozen["revision"], 4);
    assert_eq!(
        save(&owner_token, json!({"content":"10","expected_revision":4}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let version = frozen["lock_version"].as_i64().unwrap();
    let unfrozen = value(
        metadata(json!({"read_only":false,"expected_lock_version":version}))
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(unfrozen["can_write"], true);
    sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
        .bind(grant)
        .execute(&pool)
        .await
        .unwrap();
    let revoked = value(
        client
            .get(format!("{url}/datasets?tag_id={tag}"))
            .bearer_auth(&reader_token)
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(revoked, json!({"total": 0, "items": []}));
    assert_eq!(
        shared("").send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(format!("{history_url}/1"))
            .bearer_auth(&reader_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let version = unfrozen["lock_version"].as_i64().unwrap();
    let published = value(
        metadata(json!({"global_access":1, "expected_lock_version":version}))
            .send().await.unwrap(),
        StatusCode::OK,
    ).await;
    assert_eq!(published["global_access"], 1);
    assert_eq!(published["lock_version"], version + 1);
    assert_eq!(shared("").send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(
        metadata(json!({"group_access":2, "expected_lock_version":version+1}))
            .send().await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let restricted = value(
        metadata(json!({
            "global_access":0,"group_access":0,"summary_content":null,
            "expected_lock_version":version+1
        })).send().await.unwrap(),
        StatusCode::OK,
    ).await;
    assert!(restricted["summary_content"].is_null());
    assert_eq!(shared("").send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let version = restricted["lock_version"].as_i64().unwrap();
    // An admin relying solely on public write access may revoke that access.
    // The PATCH returns the locked document, subsequent reads must be denied.
    let (_, admin_token) = user(&pool, &["DATASET_ADMIN"]).await;
    let public = value(
        metadata(json!({"global_access":2,"expected_lock_version":version}))
            .send().await.unwrap(),
        StatusCode::OK,
    ).await;
    assert_eq!(shared("").send().await.unwrap().status(), StatusCode::OK);
    let denied = value(
        client.patch(&base)
            .bearer_auth(&admin_token)
            .header("content-type", "application/json")
            .body(json!({
                "global_access":0,"expected_lock_version":public["lock_version"]
            }).to_string())
            .send().await.unwrap(),
        StatusCode::OK,
    ).await;
    assert_eq!(denied["global_access"], 0);
    assert_eq!(denied["can_write"], false);
    assert_eq!(denied["can_manage"], false);
    assert_eq!(denied["can_delete"], false);
    assert_eq!(shared("").send().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        client.get(&base).bearer_auth(&admin_token).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let version = denied["lock_version"].as_i64().unwrap();
    assert_eq!(
        client
            .delete(format!("{base}?expected_lock_version={version}"))
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .get(&base)
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(history().send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let rows_retained = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.document_revisions WHERE document_id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows_retained, 2,
        "soft deletion must not erase the sealed history"
    );
    // A summary produced by Python stays current across formatting-only
    // edits and is queued again once the underlying JSON values change.
    let baseline = json!({"value":"é".repeat(1500)}).to_string();
    sqlx::query(
        "UPDATE public.documents SET content=$2,summary_source_text=$2,
         summary_content='Synthetic generated summary',summary_generated=true
         WHERE id=$1",
    )
    .bind(private_id)
    .bind(&baseline)
    .execute(&pool)
    .await
    .unwrap();
    for (revision, content, pending) in [
        (1, format!(" {baseline}\n"), false),
        (2, baseline.replace('é', "a"), true),
        (3, baseline, false),
    ] {
        let updated = value(
            client
                .put(format!("{url}/datasets/{private_id}/content"))
                .bearer_auth(&owner_token)
                .header("content-type", "application/json")
                .body(json!({"content":content,"expected_revision":revision}).to_string())
                .send()
                .await
                .unwrap(),
            StatusCode::OK,
        ).await;
        assert_eq!(updated["summary_pending"], pending);
    }
    // The historical write counters must never throttle a legitimate edit.
    sqlx::query(
        "UPDATE public.dataset_write_budgets
                 SET window_start=clock_timestamp(),writes=30,bytes_written=4000000
                 WHERE dataset_id=$1",
    )
    .bind(private_id)
    .execute(&pool)
    .await
    .unwrap();
    let large = format!("[\"{}\"]", "x".repeat(4_000_001));
    let saved = value(
        client
            .put(format!("{url}/datasets/{private_id}/content"))
            .bearer_auth(&owner_token)
            .header("content-type", "application/json")
            .body(json!({"content":large,"expected_revision":4}).to_string())
            .send()
            .await
            .unwrap(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(saved["revision"], 5);
    assert_eq!(saved["content"], large);
    listener_task.abort();
}
