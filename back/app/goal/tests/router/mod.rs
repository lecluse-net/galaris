use reqwest::{Client, Method};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;

use super::*;

#[test]
fn cycle_pagination_accepts_large_pages_and_rejects_overflow() {
    let query = CycleQuery {
        page: 2,
        page_size: 500,
    };
    assert!(matches!(query.offset(), Ok(500)));
    let huge = CycleQuery {
        page: i64::MAX,
        ..query
    };
    assert!(huge.offset().is_err());
    assert!(
        CycleQuery {
            page: 1,
            page_size: 501
        }
        .offset()
        .is_ok()
    );
}

#[test]
fn category_label_is_trimmed_and_rejects_empty_or_oversized_values() {
    assert!(matches!(
        category_label(&CategoryWrite {
            label: "  Étapes  ".into()
        }),
        Ok("Étapes")
    ));
    for label in [" ".into(), "x".repeat(201), "bad\0label".into()] {
        assert!(category_label(&CategoryWrite { label }).is_err());
    }
}

pub(in crate::app::goal) async fn user(pool: &PgPool, role: &[&str]) -> (i32, String) {
    crate::subscribe_scheduled_events();
    let identity = Uuid::new_v4();
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(format!("goal-{identity}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role_id: i32 = sqlx::query_scalar("INSERT INTO roles (code) VALUES ($1) RETURNING id")
        .bind(format!("goal-{identity}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO role_privileges (role_id, privilege_id)
         SELECT $1, id FROM privileges WHERE code = ANY($2)",
    )
    .bind(role_id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO assignments (user_id, role_id, is_default) VALUES ($1, $2, true)")
        .bind(id)
        .bind(role_id)
        .execute(pool)
        .await
        .unwrap();
    let token = format!("ut_{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO user_tokens (user_id, token_encrypted, token_hash, enabled)
         VALUES ($1, 'synthetic', $2, true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (id, token)
}

pub(in crate::app::goal) async fn call(
    client: &Client,
    method: Method,
    path: &str,
    bearer: Option<&str>,
    payload: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = client.request(method, path);
    if let Some(bearer) = bearer {
        request = request.bearer_auth(bearer);
    }
    if let Some(payload) = payload {
        request = request
            .header("content-type", "application/json")
            .header("x-editorial-profile-version", "1")
            .body(payload.to_string());
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    (
        status,
        serde_json::from_str(&body).unwrap_or(Value::String(body)),
    )
}

async fn open_direct_room(pool: &PgPool, agent: i32, owner: i32) {
    let mut tx = pool.begin().await.unwrap();
    let endpoint = crate::app::messenger::native_room::lock_connection(&mut tx, agent)
        .await
        .unwrap()
        .expect("active Chat connection");
    endpoint
        .create(&mut tx, owner, None, None, true)
        .await
        .unwrap()
        .expect("direct room");
    tx.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_goal_create_resume_and_queue_with_live_referrer_and_private_tracking() {
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let (owner, editor) = user(&pool, &["GOAL_EDIT"]).await;
    let (_, outsider) = user(&pool, &["GOAL_EDIT"]).await;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles (label, gender) VALUES ('Test', 'N') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents (user_id,title_id,first_name,last_name,code)
         VALUES ($1,$2,'Synthetic','Goal',$3) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("goal-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO services (code,label,description,connection_schema,can_disable)
         VALUES ('chat','Chat','Synthetic native Chat','{}',false) ON CONFLICT (code) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections (service_id,agent_id,active)
         SELECT id,$1,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    use crate::core::websocket::{
        self,
        tests::{connect, packet},
    };
    let (app, io) = websocket::attach(
        routes().with_state(state.clone()),
        state.clone(),
        "https://example.invalid",
        &crate::WEBSOCKET_POLICIES,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!("http://{}/api/goals", listener.local_addr().unwrap());
    let socket = format!(
        "ws://{}/socket.io/?EIO=4&transport=websocket",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let lookup = format!("{uri}/referrers/messenger?agent_id={agent}&q=user%3A{owner}");
    let (status, absent) = call(&client, Method::GET, &lookup, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        absent,
        json!([]),
        "A live account alone cannot receive a Goal notification"
    );
    open_direct_room(&pool, agent, owner).await;
    let (status, options) = call(&client, Method::GET, &lookup, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK, "{options}");
    let found = options
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["is_current_user"] == true)
        .unwrap();
    assert_eq!(found["connection_id"], connection);
    let body = json!({
        "title":"Synthetic validated goal token=synthetic-secret", "description":"<p>Verify the synthetic inventory. Pass<strong>word</strong>: synthetic-secret</p>",
        "agent_id":agent, "active":false, "cycle_delay_seconds":600,
        "referrer":{"type":"MESSENGER","connection_id":connection,
                    "user_id":found["user_id"],"display_name":found["display_name"]}
    });
    assert_eq!(
        call(
            &client,
            Method::POST,
            &uri,
            Some(&outsider),
            Some(body.clone())
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, initial) = call(&client, Method::POST, &uri, Some(&editor), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{initial}");
    assert_eq!(initial["status"], "PAUSED");
    assert_eq!(
        initial["title"],
        "Synthetic validated goal token=[redacted]"
    );
    assert!(
        !initial["description"]
            .as_str()
            .unwrap()
            .contains("synthetic-secret")
    );
    assert!(
        initial["description"]
            .as_str()
            .unwrap()
            .contains("[redacted]")
    );
    assert_eq!(initial["tracking_content"], "");
    assert_eq!(initial["revision"], 1);
    assert_eq!(initial["requester_user_id"], owner);
    assert!(initial["next_cycle_at"].is_null());
    let goal = Uuid::parse_str(initial["id"].as_str().unwrap()).unwrap();
    let projections = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.memory_automation_jobs
             WHERE kind='source_projection' AND payload->>'source_kind'='goal'
             AND payload->>'source_id'=$1 AND payload->>'action'='upsert'",
        )
        .bind(goal.to_string())
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(projections().await, 1);
    let doc = Uuid::parse_str(initial["tracking_document_id"].as_str().unwrap()).unwrap();
    let authorized: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM documents d JOIN document_revisions r ON r.document_id=d.id
            JOIN share_effective_access s ON s.share_id=d.share_id AND s.agent_id=$2 AND s.can_write
            WHERE d.id=$1 AND d.owner_agent_id=$2 AND d.deletion_protected AND d.visibility='private'
            AND d.metadata->>'goal_id'=$3::uuid::text
            AND d.metadata->>'goal_document_kind'='tracking' AND r.revision=1)",
    ).bind(doc).bind(agent).bind(goal).fetch_one(&pool).await.unwrap();
    assert!(authorized);

    let detail = format!("{uri}/{goal}");
    let listing = format!("{uri}?agent_id={agent}&q=synthetic%20inventory&sort_by=agent&limit=501");
    let (status, page) = call(&client, Method::GET, &listing, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 1);
    assert_eq!(page["summary"]["paused"], 1);
    assert_eq!(page["items"][0]["id"], json!(goal));
    assert_eq!(page["items"][0]["tracking_document_id"], json!(doc));
    let (status, page) = call(&client, Method::GET, &listing, Some(&outsider), None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 0);
    let (status, page) = call(
        &client,
        Method::GET,
        &format!("{listing}&skip=1"),
        Some(&editor),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["items"], json!([]));
    assert_eq!(page["total"], 1);
    let notice = json!({"id":goal, "title":"obsolete", "category_id":123});
    let mut allowed = connect(&socket, &editor, "goal.update").await;
    let mut denied = connect(&socket, &outsider, "goal.update").await;
    let mut db = pool.acquire().await.unwrap();
    websocket::notify(&mut db, "goal.update", None, notice)
        .await
        .unwrap();
    drop(db);
    let received = packet(&mut allowed).await;
    let event: Value = serde_json::from_str(received.strip_prefix("42").unwrap()).unwrap();
    assert_eq!(event[0], "goal.update");
    let row = &event[1]["data"];
    assert_eq!(row["title"], initial["title"]);
    assert_eq!(row["id"], json!(goal));
    assert!(row.get("category_id").is_none());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), packet(&mut denied))
            .await
            .is_err()
    );
    drop((allowed, denied));
    state.shutdown.cancel();
    io.close().await;
    let resume = format!("{detail}/resume");
    let launch = format!("{detail}/run-now");
    assert_eq!(
        call(&client, Method::GET, &detail, Some(&outsider), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, active) = call(
        &client,
        Method::POST,
        &resume,
        Some(&editor),
        Some(json!({"expected_revision":1})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{active}");
    assert_eq!(active["status"], "ACTIVE");
    assert_eq!(projections().await, 2);
    assert!(active["next_cycle_at"].is_string());
    assert!(active["manual_run_requested_at"].is_null());

    let edit = json!({
        "expected_revision":active["revision"],"title":"Replanned inventory",
        "description":"<p>Review the <em>updated</em> inventory.</p>",
        "tracking_content":"<p>First checkpoint</p>","cycle_delay_seconds":null,
        "recurrence":{"timezone":"UTC","start_at":"2099-01-01T10:00:00Z","frequency":"DAILY"}
    });
    for (token, body, expected) in [
        (&outsider, edit.clone(), StatusCode::NOT_FOUND),
        (
            &editor,
            json!({"expected_revision":active["revision"],"description":"<p>-----BEGIN PRIVATE KEY-----</p>"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            &editor,
            json!({"expected_revision":1,"title":"Stale"}),
            StatusCode::CONFLICT,
        ),
        (
            &editor,
            json!({"expected_revision":active["revision"],"process_definition_id":1}),
            StatusCode::FORBIDDEN,
        ),
        (
            &editor,
            json!({"expected_revision":active["revision"],"cycle_delay_seconds":null,
                "parent_goal_id":Uuid::new_v4()}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, error) = call(&client, Method::PUT, &detail, Some(token), Some(body)).await;
        assert_eq!(status, expected, "{error}");
    }
    let (status, updated) = call(&client, Method::PUT, &detail, Some(&editor), Some(edit)).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["revision"], 3);
    assert_eq!(updated["description"], "<p>Review the <em>updated</em> inventory.</p>");
    assert_eq!(updated["status"], "ACTIVE");
    assert_eq!(updated["tracking_document_id"], json!(doc));
    assert_eq!(updated["tracking_content"], "<p>First checkpoint</p>");
    assert!(updated["next_cycle_at"].is_null());
    assert!(updated.get("manual_run_requested_at").is_some());
    let planned: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM goal_calendar_plans WHERE goal_id=$1 AND valid_until IS NULL
          AND title='Replanned inventory' AND next_at='2099-01-01T10:00:00Z')",
    )
    .bind(goal)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(planned);

    let (status, queued) = call(
        &client,
        Method::POST,
        &launch,
        Some(&editor),
        Some(json!({"expected_revision":updated["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{queued}");
    assert!(queued["manual_run_requested_at"].is_string());
    assert_eq!(queued["next_cycle_at"], queued["manual_run_requested_at"]);
    assert!(queued["current_work_id"].is_null());
    let (status, _) = call(
        &client,
        Method::PUT,
        &detail,
        Some(&editor),
        Some(json!({"expected_revision":queued["revision"],"title":"Changed after authorization"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, fresh) = call(&client, Method::GET, &detail, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    assert_eq!(fresh["revision"], queued["revision"]);
    assert_eq!(fresh["title"], updated["title"]);
    assert_eq!(
        fresh["manual_run_requested_at"],
        queued["manual_run_requested_at"]
    );
    let repeat = json!({"expected_revision":queued["revision"]});
    let (_, repeated) = call(
        &client,
        Method::POST,
        &launch,
        Some(&editor),
        Some(repeat.clone()),
    )
    .await;
    assert_eq!(repeated["revision"], queued["revision"]);
    assert_eq!(
        repeated["manual_run_requested_at"],
        queued["manual_run_requested_at"]
    );
    assert_eq!(
        call(
            &client,
            Method::POST,
            &launch,
            Some(&editor),
            Some(json!({"expected_revision":1}))
        )
        .await
        .0,
        StatusCode::CONFLICT,
    );
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        call(&client, Method::POST, &launch, Some(&editor), Some(repeat))
            .await
            .0,
        StatusCode::CONFLICT,
    );
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM goal_cycles WHERE goal_id=$1),
                (SELECT count(*) FROM work WHERE goal_id=$1)",
    )
    .bind(goal)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        counts,
        (0, 0),
        "queueing is not a claimed or completed execution"
    );
    let (status, paused) = call(
        &client,
        Method::POST,
        &format!("{detail}/pause"),
        Some(&editor),
        Some(json!({"expected_revision":queued["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["status"], "PAUSED");
    assert!(paused["manual_run_requested_at"].is_null());
    let (status, completed) = call(
        &client,
        Method::POST,
        &format!("{detail}/complete"),
        Some(&editor),
        Some(json!({"expected_revision":paused["revision"]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(completed["status"], "COMPLETED");
    assert_eq!(
        call(&client, Method::DELETE, &detail, Some(&outsider), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(&client, Method::DELETE, &detail, Some(&editor), None)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(&client, Method::GET, &detail, Some(&editor), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    server.abort();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_goal_categories_and_cycle_history_enforce_scope_and_preserve_rows() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (owner, editor) = user(&pool, &["GOAL_EDIT"]).await;
    let (_, other) = user(&pool, &["GOAL_EDIT", "AGENT_MANAGE_ALL"]).await;
    let (_, out_of_scope) = user(&pool, &["GOAL_ACCESS"]).await;
    let (_, no_grant) = user(&pool, &[]).await;

    let app = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let prefix = format!("http://{}/api/goals", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let categories = format!("{prefix}/categories");
    assert_eq!(
        call(&client, Method::GET, &categories, None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&client, Method::GET, &categories, Some(&no_grant), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (created, category) = call(
        &client,
        Method::POST,
        &categories,
        Some(&editor),
        Some(json!({"label": "  Étapes  "})),
    )
    .await;
    assert_eq!(created, StatusCode::CREATED, "{category}");
    assert_eq!(category["label"], "Étapes");
    assert_eq!(category["created_by"], owner);
    let id = i32::try_from(category["id"].as_i64().unwrap()).unwrap();
    let category_uri = format!("{categories}/{id}");
    assert_eq!(
        call(&client, Method::GET, &categories, Some(&other), None).await,
        (StatusCode::OK, json!([]))
    );
    assert_eq!(
        call(&client, Method::DELETE, &category_uri, Some(&other), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, renamed) = call(
        &client,
        Method::PUT,
        &category_uri,
        Some(&editor),
        Some(json!({"label": "Livraison"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["label"], "Livraison");
    assert_eq!(renamed["updated_by"], owner);
    let version = "SELECT ctid::text FROM goal_categories WHERE id=$1";
    let before: String = sqlx::query_scalar(version).bind(id).fetch_one(&pool).await.unwrap();
    let (status, same) = call(
        &client,
        Method::PUT,
        &category_uri,
        Some(&editor),
        Some(json!({"label": " Livraison "})),
    ).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(same, renamed);
    let after: String = sqlx::query_scalar(version).bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(before, after);

    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles (label, gender) VALUES ('Test', 'N') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO agents (user_id, title_id, first_name, last_name, code)
         VALUES ($1, $2, 'Synthetic', 'Goal', $3) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("goal-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let document = Uuid::new_v4();
    sqlx::query("INSERT INTO share_configs (id, resource_kind) VALUES ($1,'document')")
        .bind(document)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO documents
            (id, title, provider_code, resource_id, content_hash, share_id, share_kind, content)
         VALUES ($1, 'Synthetic tracking', 'native', $1::uuid::text, 'synthetic', $1, 'document', '<p>Synthetic tracking</p>')",
    )
    .bind(document)
    .execute(&pool)
    .await
    .unwrap();
    let goal = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO goals (id, agent_id, category_id, title, description, tracking_document_id, deleted_at)
         VALUES ($1, $2, $3, 'Synthetic goal', '<p>Synthetic trace</p>', $4, NULL)",
    )
    .bind(goal)
    .bind(agent)
    .bind(id)
    .bind(document)
    .execute(&pool)
    .await
    .unwrap();
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO work (id, label, ai, cost) VALUES ($1, 'Synthetic Work', true, 0.125)",
    )
    .bind(work)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO goal_cycles (id, goal_id, sequence, work_id, evidence)
         VALUES ($1, $2, 1, NULL, '[]'), ($3, $2, 2, $4, '[\"Synthetic checkpoint\"]')",
    )
    .bind(Uuid::new_v4())
    .bind(goal)
    .bind(Uuid::new_v4())
    .bind(work)
    .execute(&pool)
    .await
    .unwrap();
    let tree_uri = format!("{prefix}/tree");
    assert_eq!(
        call(&client, Method::GET, &tree_uri, Some(&out_of_scope), None).await,
        (StatusCode::OK, json!({"total":0,"items":[]}))
    );
    let (status, tree) = call(&client, Method::GET, &tree_uri, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK, "{tree}");
    assert_eq!(tree["total"], 1);
    assert_eq!(tree["items"][0]["id"], json!(goal));
    assert_eq!(tree["items"][0]["agent_name"], "Synthetic Goal");
    assert!(tree["items"][0].get("description").is_none());
    let settings = format!("{prefix}/settings");
    let (_, local_admin) = user(&pool, &["GOAL_CONFIG_EDIT"]).await;
    assert_eq!(
        call(
            &client,
            Method::PATCH,
            &settings,
            Some(&local_admin),
            Some(json!({"globally_paused":true}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let mut tx = pool.begin().await.unwrap();
    windows::update(&mut tx, json!({"globally_paused":true}))
        .await
        .unwrap();
    windows::update(&mut tx, json!({"goals_paused":false}))
        .await
        .unwrap();
    // Replaying the same patch keeps the persisted row untouched.
    let version = "SELECT ctid::text FROM params WHERE name='goal.runtime.settings'";
    let before: String = sqlx::query_scalar(version).fetch_one(&mut *tx).await.unwrap();
    windows::update(&mut tx, json!({"goals_paused":false}))
        .await
        .unwrap();
    let after: String = sqlx::query_scalar(version).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(before, after);
    let current = windows::settings(&mut tx).await.unwrap().status(
        true,
        chrono::Utc::now(),
        chrono_tz::Tz::UTC,
    );
    assert_eq!(current["globally_paused"], false);
    assert_eq!(current["self_learning_paused"], true);
    assert!(
        windows::update(&mut tx, json!({"schedule_enabled":true,"schedule":[]}))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    let options = format!("{prefix}/process-options?agent_id={agent}");
    assert_eq!(
        call(&client, Method::GET, &options, Some(&editor), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &client,
            Method::DELETE,
            &format!("{prefix}/{goal}"),
            Some(&editor),
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&client, Method::GET, &settings, Some(&editor), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (_, config) = user(&pool, &["GOAL_CONFIG_ACCESS"]).await;
    let (status, data) = call(&client, Method::GET, &settings, Some(&config), None).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert!(data["schedule"].is_array());
    let runtime = format!("{prefix}/runtime-status");
    let (status, data) = call(&client, Method::GET, &runtime, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert!(data["is_active"].is_boolean());
    assert!(data.get("schedule").is_none());
    let cycles_uri = format!("{prefix}/{goal}/cycles?page=1&page_size=1");
    assert_eq!(
        call(&client, Method::GET, &cycles_uri, Some(&out_of_scope), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    for bearer in [&editor, &other] {
        let (status, history) = call(&client, Method::GET, &cycles_uri, Some(bearer), None).await;
        assert_eq!(status, StatusCode::OK, "{history}");
        assert_eq!(history["total"], 2);
        assert_eq!(history["items"][0]["sequence"], 2);
        assert_eq!(history["items"][0]["work_id"], json!(work));
        assert_eq!(history["items"][0]["work_cost"], 0.125);
        assert_eq!(
            history["items"][0]["evidence"],
            json!(["Synthetic checkpoint"])
        );
    }
    sqlx::query(
        "UPDATE goal_cycles SET work_finished_at = now(), work_cost = 0.125 WHERE work_id = $1",
    )
    .bind(work)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE work SET cost = 0.25 WHERE id = $1")
        .bind(work)
        .execute(&pool)
        .await
        .unwrap();
    let (status, frozen) = call(&client, Method::GET, &cycles_uri, Some(&editor), None).await;
    assert_eq!(status, StatusCode::OK, "{frozen}");
    assert_eq!(frozen["items"][0]["work_cost"], 0.125);
    assert_eq!(
        call(&client, Method::DELETE, &category_uri, Some(&editor), None)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let assignment: (Option<i32>, i32) =
        sqlx::query_as("SELECT category_id, revision FROM goals WHERE id = $1")
            .bind(goal)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(assignment, (None, 2));
    assert_eq!(
        call(&client, Method::GET, &categories, Some(&editor), None).await,
        (StatusCode::OK, json!([]))
    );
    server.abort();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_goal_transfer_moves_tracking_access_and_queues_manual_run() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (owner, editor) = user(&pool, &["GOAL_EDIT"]).await;
    let (_, outsider) = user(&pool, &["GOAL_EDIT"]).await;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label,gender) VALUES ('Synthetic','N') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut agents = Vec::new();
    for _ in 0..2 {
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO agents(user_id,title_id,first_name,last_name,code)
             VALUES($1,$2,'Test','Native',$3) RETURNING id",
        )
        .bind(owner)
        .bind(title)
        .bind(format!("goal-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await
        .unwrap();
        agents.push(agent);
    }
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema,can_disable,messenger_config)
         VALUES('chat','Chat','Synthetic','{}',false,'{\"service\":\"internal\"}')
         ON CONFLICT(code) DO UPDATE SET messenger_config=coalesce(services.messenger_config,excluded.messenger_config)"
    ).execute(&pool).await.unwrap();
    for agent in &agents {
        sqlx::query(
            "INSERT INTO connections(service_id,agent_id,active)
             SELECT id,$1,true FROM services WHERE code='chat'",
        )
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
        open_direct_room(&pool, *agent, owner).await;
    }
    let app = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!("http://{}/api/goals", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let mut refs = Vec::new();
    for agent in &agents {
        let url = format!("{uri}/referrers/messenger?agent_id={agent}&q=user%3A{owner}");
        let (status, options) = call(&client, Method::GET, &url, Some(&editor), None).await;
        assert_eq!(status, StatusCode::OK, "{options}");
        assert_eq!(options[0]["is_current_user"], true, "{options}");
        refs.push(
            json!({"type":"MESSENGER","connection_id":options[0]["connection_id"],
            "user_id":options[0]["user_id"],"display_name":options[0]["display_name"]}),
        );
    }
    let input = json!({"title":"Owned goal","description":"<p>Verify scope</p>",
        "agent_id":agents[0],"referrer":refs[0],"active":false,"cycle_delay_seconds":600});
    let (status, initial) = call(&client, Method::POST, &uri, Some(&editor), Some(input)).await;
    assert_eq!(status, StatusCode::CREATED, "{initial}");
    let goal: Uuid = serde_json::from_value(initial["id"].clone()).unwrap();
    let detail = format!("{uri}/{goal}");
    let edit = json!({"agent_id":agents[1],"referrer":refs[1],"expected_revision":initial["revision"],
        "tracking_content":"<p>First checkpoint</p>","title":"Transferred"});
    assert_eq!(
        call(
            &client,
            Method::PUT,
            &detail,
            Some(&outsider),
            Some(edit.clone())
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, changed) = call(
        &client,
        Method::PUT,
        &detail,
        Some(&editor),
        Some(edit.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(
        changed["tracking_document_id"],
        initial["tracking_document_id"]
    );
    assert_eq!(changed["tracking_content"], "<p>First checkpoint</p>");
    assert_eq!(changed["agent_id"], agents[1]);
    assert_eq!(
        call(&client, Method::PUT, &detail, Some(&editor), Some(edit))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let grants: Vec<i32> = sqlx::query_scalar(
        "SELECT e.agent_id FROM share_effective_access e JOIN documents d ON d.share_id=e.share_id
         JOIN goals g ON g.tracking_document_id=d.id WHERE g.id=$1 AND e.agent_id=ANY($2) AND e.can_write"
    ).bind(goal).bind(&agents).fetch_all(&pool).await.unwrap();
    assert_eq!(grants, vec![agents[1]]);
    let mut revision = changed["revision"].clone();
    for command in ["resume", "run-now"] {
        let (status, goal) = call(
            &client,
            Method::POST,
            &format!("{detail}/{command}"),
            Some(&editor),
            Some(json!({"expected_revision":revision})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{goal}");
        assert_eq!(goal["status"], "ACTIVE");
        revision = goal["revision"].clone();
    }
    let pending: bool = sqlx::query_scalar(
        "SELECT manual_run_requested_at IS NOT NULL AND EXISTS(
            SELECT FROM goal_manual_runs WHERE goal_id=$1) FROM goals WHERE id=$1",
    )
    .bind(goal)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(pending);
    server.abort();
}
