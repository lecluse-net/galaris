use reqwest::{Client, Method, Response};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tokio_util::sync::CancellationToken;

use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin (the journal is purged)"]
async fn postgres_incident_journal_filters_reviews_and_purges_with_distinct_privileges() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&url)
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        database, "rust_test",
        "this test permanently clears the test journal"
    );
    let (_, reader) = grant(&pool, &[ACCESS]).await;
    let (editor_role, editor) = grant(&pool, &[EDIT]).await;
    let (_, purger) = grant(&pool, &[PURGE]).await;
    let (_, outsider) = grant(&pool, &[]).await;

    let pattern = Uuid::new_v4();
    let fingerprint = pattern.simple().to_string();
    let older = Uuid::new_v4();
    let newer = Uuid::new_v4();
    let work = Uuid::new_v4();
    let attempt = Uuid::new_v4();
    let title = format!("Synthetic journal {fingerprint}");
    let message = format!("Synthetic timeout {fingerprint}");
    sqlx::query("INSERT INTO public.work(id,label,ai,status,data,cost) VALUES($1,$2,false,'SUCCESS','{}',0)")
        .bind(work)
        .bind(&title)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token)
        VALUES($1,$2,1,'execution','FAILED','synthetic',gen_random_uuid())")
        .bind(attempt)
        .bind(work)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.failure_patterns
        (id, fingerprint, kind, category, title, first_seen_at, last_seen_at, occurrence_count)
        VALUES ($1,$2,'llm','timeout',$3,now() - interval '1 minute',now(),2)",
    )
    .bind(pattern)
    .bind(&fingerprint)
    .bind(&title)
    .execute(&pool)
    .await
    .unwrap();
    for (id, recovered) in [(older, true), (newer, false)] {
        sqlx::query("INSERT INTO public.failure_incidents
            (id, pattern_id, idempotency_key, kind, category, phase, severity, error_type,
             error_message, recovered_at, occurred_at, work_id, work_attempt_id)
            VALUES ($1,$2,$3,'llm','timeout','execution','error','TimeoutError',$4,
             CASE WHEN $5 THEN now() END, CASE WHEN $5 THEN now()-interval '1 minute' ELSE now() END,$6,$7)")
            .bind(id).bind(pattern).bind(format!("synthetic:{id}")).bind(&message).bind(recovered)
            .bind(work).bind(attempt)
            .execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO public.failure_incident_traces
            (incident_id, schema_version, payload, redacted_fields, content_hash, byte_size)
            VALUES ($1,'galaris.failure-trace/v1',$2,$3,'hash',16)",
        )
        .bind(id)
        .bind(json!({"key":"[REDACTED]"}))
        .bind(json!(["$.key"]))
        .execute(&pool)
        .await
        .unwrap();
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/incidents", listener.local_addr().unwrap());
    let app = routes().layer(axum::middleware::from_fn(crate::core::http::performance::observe)).with_state(AppState {
        pool: pool.clone(),
        encryption: None,
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap();
    let list = format!("{base}?page_size=1&search={fingerprint}&kind=llm&category=timeout");
    let read = |url: &str, bearer: &str| client.get(url).bearer_auth(bearer);
    read(&format!("{base}/{newer}?private=synthetic"), &reader).send().await.unwrap();
    let idle_transaction = pool.begin().await.unwrap();
    let metrics = format!("{base}/metrics");
    assert_eq!(client.get(&metrics).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert_eq!(read(&metrics, &outsider).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    let body = read(&metrics, &reader).send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
    assert!(body.contains("/api/incidents/{incident_id}"));
    assert!(body.contains("galaris_db_activity_available 1\n"));
    assert!(body.contains("galaris_db_idle_transaction 1\n"));
    assert!(body.contains("galaris_process_read_bytes_total "));
    assert!(!body.contains(&newer.to_string()) && !body.contains("private=synthetic"));
    idle_transaction.rollback().await.unwrap();
    let change = |bearer: &str, body: Value| {
        client
            .patch(format!("{base}/patterns/{pattern}"))
            .bearer_auth(bearer)
            .json(&body)
    };
    let purge = |bearer: &str| client.delete(format!("{base}/cleanup")).bearer_auth(bearer);
    let purge_pattern = |id: Uuid, bearer: &str| {
        client
            .delete(format!("{base}/patterns/{id}"))
            .bearer_auth(bearer)
    };
    assert_eq!(
        client.get(&list).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    for token in [&purger, &outsider] {
        assert_eq!(
            read(&list, token).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let first = value(read(&list, &reader).send().await.unwrap()).await;
    assert_eq!(first["total"], 2);
    assert_eq!(first["page"], 1);
    assert_eq!(first["page_size"], 1);
    assert_eq!(first["items"][0]["id"], newer.to_string());
    assert_eq!(first["items"][0]["pattern_occurrence_count"], 2);
    assert!(first["items"][0].get("trace").is_none());
    let second = value(
        read(&format!("{list}&page=2"), &editor)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(second["items"][0]["id"], older.to_string());
    let beyond = value(
        read(&format!("{list}&page=3"), &reader)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(beyond["total"], 2);
    assert_eq!(beyond["items"], json!([]));
    let recovered = value(
        read(&format!("{list}&recovered=yes"), &reader)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(recovered["total"], 1);
    assert_eq!(recovered["items"][0]["id"], older.to_string());
    let extended = value(
        read(
            &format!("{base}?page_size=501&search={}", "x".repeat(301)),
            &reader,
        )
        .send()
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(extended["page_size"], 501);
    let expanded = value(
        read(&format!("{base}/recent?page_size=51"), &reader)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(expanded["page_size"], 51);
    for filter in ["page=0", "page_size=0", "recovered=maybe"] {
        assert_eq!(
            read(&format!("{base}?{filter}"), &reader)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    let recent = value(
        read(&format!("{base}/recent?page_size=1"), &reader)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let summary = recent["items"][0].as_object().unwrap();
    assert_eq!(summary.len(), 4);
    assert_eq!(summary["id"], newer.to_string());
    assert!(summary.get("error_message").is_none());
    let url = format!("{base}/{newer}");
    assert_eq!(
        read(&url, &outsider).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let detail = value(read(&url, &reader).send().await.unwrap()).await;
    assert_eq!(detail["trace"]["key"], "[REDACTED]");
    assert_eq!(detail["redacted_fields"], json!(["$.key"]));
    assert_eq!(detail["pattern"]["title"], title);
    for row in [&first["items"][0], &detail] {
        assert_eq!(row["work_id"], work.to_string());
        assert_eq!(row["work_attempt_id"], attempt.to_string());
        assert!(row.get("task_id").is_none());
        assert!(row.get("task_attempt_id").is_none());
    }
    assert_eq!(
        read(&format!("{base}/{}", Uuid::new_v4()), &reader)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        change(&reader, json!({"status":"resolved"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        change(&editor, json!({"status":"impossible"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let note = "x".repeat(100_001);
    let reviewed = value(
        change(
            &editor,
            json!({"diagnosis": note, "remediation": note, "root_cause": note}),
        )
        .send()
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(reviewed["remediation"].as_str(), Some(note.as_str()));
    assert_eq!(
        change(&editor, json!({"fixed_by_commit": "x".repeat(201)}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let resolved = value(change(&editor, json!({"status":"resolved","diagnosis":"Synthetic diagnosis","root_cause":"Synthetic cause","fixed_by_commit":"abc123","regression_test":"synthetic_check"})).send().await.unwrap()).await;
    assert_eq!(resolved["status"], "resolved");
    assert!(resolved["resolved_at"].is_string());
    let patterns = value(
        read(
            &format!("{base}/patterns?status=resolved&search=Synthetic%20diagnosis"),
            &reader,
        )
        .send()
        .await
        .unwrap(),
    )
    .await;
    assert!(
        patterns["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == pattern.to_string())
    );
    let reopened = value(
        change(&editor, json!({"status":"triaged","diagnosis":null}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(reopened["resolved_at"].is_null());
    assert_eq!(reopened["diagnosis"], "Synthetic diagnosis");
    assert_eq!(reopened["fixed_by_commit"], "abc123");
    assert_eq!(reopened["regression_test"], "synthetic_check");
    let unchanged = value(
        change(&editor, json!({"status":"triaged","diagnosis":"Synthetic diagnosis"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(unchanged, reopened);
    for token in [&reader, &editor, &outsider] {
        assert_eq!(
            purge_pattern(pattern, token).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(editor_role)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read(&format!("{base}/metrics"), &editor).send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        change(&editor, json!({"status":"ignored"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    assert_eq!(
        purge(&reader).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        read(&url, &reader).send().await.unwrap().status(),
        StatusCode::OK
    );
    let unrelated = Uuid::new_v4();
    sqlx::query("INSERT INTO public.failure_patterns
        (id, fingerprint, kind, category, title, first_seen_at, last_seen_at)
        VALUES ($1,$2,'tool','tool_runtime','Unrelated synthetic failure',now(),now())")
        .bind(unrelated)
        .bind(unrelated.simple().to_string())
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        let response = purge_pattern(pattern, &purger).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(response.bytes().await.unwrap().is_empty());
    }
    for removed in [older, newer] {
        assert_eq!(
            read(&format!("{base}/{removed}"), &reader).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    let remaining = value(read(&format!("{base}/patterns"), &reader).send().await.unwrap()).await;
    let items = remaining["items"].as_array().unwrap();
    assert!(items.iter().all(|item| item["id"] != pattern.to_string()));
    assert!(items.iter().any(|item| item["id"] == unrelated.to_string()));
    let trace_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.failure_incident_traces WHERE incident_id IN ($1, $2)",
    )
    .bind(older)
    .bind(newer)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(trace_count, 0);

    let response = purge(&purger).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await.unwrap().is_empty());
    assert_eq!(
        read(&url, &reader).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM public.failure_incidents),
        (SELECT count(*) FROM public.failure_incident_traces),
        (SELECT count(*) FROM public.failure_patterns)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 0));
    let linked_work_preserved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.work_attempts WHERE id = $1 AND work_id = $2)",
    )
    .bind(attempt)
    .bind(work)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(linked_work_preserved);
    assert_eq!(
        client
            .request(Method::DELETE, format!("{base}/cleanup"))
            .bearer_auth(&purger)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    server.abort();
}

async fn value(response: Response) -> Value {
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn grant(pool: &PgPool, privileges: &[&str]) -> (i32, String) {
    let identity = Uuid::new_v4().simple().to_string();
    let token = format!("ut_incident_{identity}");
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password,is_active)
        VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("incident-{identity}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("incident-{identity}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.user_tokens(user_id,token_encrypted,token_hash,enabled)
        VALUES ($1,'synthetic',encode(sha256(convert_to($2,'UTF8')),'hex'),true)",
    )
    .bind(user)
    .bind(&token)
    .execute(pool)
    .await
    .unwrap();
    (role, token)
}
