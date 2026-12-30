//! Exercise the public project API with distinct identities and live roles.
use axum::http::StatusCode;
use reqwest::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::core::http::AppState;

struct Session {
    user_id: i32,
    token: String,
    base: String,
    client: Client,
}

impl Session {
    async fn new(pool: &PgPool, base: &str, privileges: &[&str]) -> Self {
        let code = format!("project-{}", Uuid::new_v4().simple());
        let token = format!("ut_{}", Uuid::new_v4());
        let user_id = sqlx::query_scalar(
            "WITH person AS (
                INSERT INTO users(email,hashed_password,is_active)
                VALUES ($1,'synthetic',true) RETURNING id
             ), assigned AS (
                INSERT INTO roles(code) VALUES ($2) RETURNING id
             ), access AS (
                INSERT INTO role_privileges(role_id,privilege_id)
                SELECT a.id,p.id FROM assigned a, privileges p WHERE p.code=ANY($3)
             ), membership AS (
                INSERT INTO assignments(user_id,role_id,is_default)
                SELECT u.id,a.id,true FROM person u, assigned a
             )
             INSERT INTO user_tokens(user_id,token_encrypted,token_hash,enabled)
             SELECT id,'synthetic',$4,true FROM person RETURNING user_id",
        )
        .bind(format!("{code}@example.invalid"))
        .bind(code)
        .bind(privileges)
        .bind(hex::encode(Sha256::digest(token.as_bytes())))
        .fetch_one(pool)
        .await
        .unwrap();
        Self {
            user_id,
            token,
            base: base.to_owned(),
            client: Client::builder().no_proxy().build().unwrap(),
        }
    }

    async fn post(&self, action: &str, body: &Value) -> (StatusCode, Value) {
        self.post_profile(action, body, "1").await
    }

    async fn post_profile(&self, action: &str, body: &Value, profile: &str) -> (StatusCode, Value) {
        let response = self
            .client
            .post(format!("{}/{action}", self.base))
            .bearer_auth(&self.token)
            .header("content-type", "application/json")
            .header("x-editorial-profile-version", profile)
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    async fn ok(&self, action: &str, body: Value) -> Value {
        let (status, result) = self.post(action, &body).await;
        assert!(
            status.is_success(),
            "{action} {body} returned {status} {result}"
        );
        result
    }

    async fn get(&self, id: i64) -> Value {
        self.ok("get", json!({"id":id})).await
    }

    async fn create(&self, title: &str, parent: Option<i64>) -> i64 {
        let mut data = json!({"title":title,"event_id":Uuid::new_v4()});
        if let Some(id) = parent {
            data["parent_id"] = json!(id);
        } else {
            data["project_id"] = self.ok("save_project", json!({"label":title})).await["id"].clone();
        }
        self.ok("create", data).await["id"].as_i64().unwrap()
    }

    async fn command(&self, id: i64, mut fields: Value) -> Value {
        fields["id"] = json!(id);
        fields["event_id"] = json!(Uuid::new_v4());
        fields["expected_lock_version"] = self.get(id).await["lock_version"].clone();
        fields
    }

    async fn apply(&self, id: i64, action: &str, fields: Value) -> Value {
        let command = self.command(id, fields).await;
        self.ok(action, command.clone()).await;
        command["event_id"].clone()
    }

    async fn reject(&self, id: i64, action: &str, fields: Value) {
        let body = self.command(id, fields).await;
        let (status, result) = self.post(action, &body).await;
        assert!(
            status.is_client_error(),
            "{action} {body} returned {status} {result}"
        );
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin synchronization"]
async fn postgres_project_read_discards_an_unfinished_transaction() {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    // Reproduce a pooled connection already inside a transaction with a snapshot.
    sqlx::raw_sql("BEGIN; SELECT set_config('project.previous_request', 'stale', true)")
        .execute(&pool)
        .await
        .unwrap();
    let mut snapshot = super::read_snapshot(&pool).await.unwrap();
    let (fresh, isolation): (bool, String) = sqlx::query_as(
        "SELECT current_setting('project.previous_request', true) IS DISTINCT FROM 'stale',
                current_setting('transaction_isolation')",
    )
    .fetch_one(&mut *snapshot)
    .await
    .unwrap();
    assert!(fresh);
    assert_eq!(isolation, "repeatable read");
    snapshot.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin synchronization"]
async fn postgres_project_tasks() {
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let encryption = std::sync::Arc::new(
        crate::core::params::crypto::Encryption::from_master_key(
            Some("synthetic project signing key for tests"),
            false,
        )
        .unwrap(),
    );
    let events = crate::app::dream::events::Engine::default();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let app = super::routes().layer(axum::Extension(events.clone())).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/project", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    crate::core::tls::install_default();
    let privileges = ["PROJECT_ACCESS", "PROJECT_EDIT", "PROJECT_COMMENT"];
    let owner = Session::new(&pool, &base, &privileges).await;
    let colleague = Session::new(&pool, &base, &privileges).await;
    let outsider = Session::new(&pool, &base, &[]).await;
    let denial = outsider.post("list", &json!({})).await;
    assert_eq!(denial.0, StatusCode::FORBIDDEN);
    assert_eq!(outsider.post("list", &Value::Null).await, denial);
    assert_eq!(outsider.post_profile("comment", &json!({}), "obsolete").await, denial);
    // The concurrent create scenario checks the owner's first open task.
    let root = concurrent_edits(&owner).await;
    project_selection(&owner, &colleague).await;
    let rules = ["file.created","file.renamed","attachment.linked","attachment.unlinked",
        "file.access_gained","file.access_lost","share.granted","share.revoked"]
        .map(|event| json!({"key":event,"event":event,"source":"project","enabled":true,
            "level":"normal","actions":["refresh_dream"]}));
    let revision: i32 = sqlx::query_scalar("INSERT INTO dream_event_rulesets(id,rules,published_by)
        SELECT coalesce(max(id),0)+1,$1,$2 FROM dream_event_rulesets RETURNING id")
        .bind(json!(rules)).bind(owner.user_id).fetch_one(&pool).await.unwrap();
    events.refresh(&pool).await.unwrap();
    attachment_roundtrip(&pool, &owner, &colleague).await;
    sqlx::query("DELETE FROM dream_event_deliveries d USING dream_event_occurrences e
        WHERE d.occurrence_id=e.id AND e.ruleset_id=$1").bind(revision).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM dream_event_occurrences WHERE ruleset_id=$1")
        .bind(revision).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO dream_event_rulesets(id,rules,published_by) VALUES($1,'[]',$2)")
        .bind(revision+1).bind(owner.user_id).execute(&pool).await.unwrap();
    events.refresh(&pool).await.unwrap();
    sqlx::query("DELETE FROM dream_event_rulesets WHERE published_by=$1")
        .bind(owner.user_id).execute(&pool).await.unwrap();
    rollup(&owner, root).await;
    moving_and_revocation(&owner, &colleague).await;
    relations(&owner, &colleague).await;
    agent_project_access(&state, owner.user_id).await;
    let manager = Session::new(
        &pool,
        &base,
        &[
            "PROJECT_ACCESS",
            "PROJECT_EDIT",
            "PROJECT_ADMIN",
            "TOPIC_ACCESS",
            "PROJECT_CONFIG_EDIT",
        ],
    )
    .await;
    let private = owner.create("Synthetic reassignment", None).await;
    assert_eq!(
        manager.post("get", &json!({"id":private})).await.0,
        StatusCode::NOT_FOUND
    );
    let parent = manager.create("Release preparation", None).await;
    let task = manager.create("Topic assignment", None).await;
    let historical = Uuid::new_v4();
    for (topic, title) in [(historical, "Packaging"), (Uuid::new_v4(), "Delivery")] {
        sqlx::query("INSERT INTO topics(id,title,description) VALUES($1,$2,'A fixture')")
            .bind(topic)
            .bind(title)
            .execute(&pool)
            .await
            .unwrap();
        manager.apply(task, "topic", json!({"topic_id":topic})).await;
        assert_eq!(
            manager.get(task).await["topics"],
            json!([{"id":topic,"title":title}])
        );
    }
    let topic = manager.get(task).await["topics"][0]["id"].clone();
    // Historical tasks can have multiple associations. Only an explicit unlink
    // may remove one of them until a single topic remains.
    sqlx::query("INSERT INTO project_task_topics(task_id,topic_id) VALUES($1,$2)")
        .bind(task as i32)
        .bind(historical)
        .execute(&pool)
        .await
        .unwrap();
    let before = manager.get(task).await;
    assert_eq!(before["topics"].as_array().unwrap().len(), 2);
    manager.reject(task, "topic", json!({"topic_id":topic})).await;
    assert_eq!(manager.get(task).await["topics"], before["topics"]);
    let third = Uuid::new_v4();
    sqlx::query("INSERT INTO topics(id,title,description) VALUES($1,'Review','A fixture')")
        .bind(third)
        .execute(&pool)
        .await
        .unwrap();
    manager
        .apply(task, "topic", json!({"topic_id":third}))
        .await;
    let multiple = manager.get(task).await;
    assert_eq!(multiple["topics"].as_array().unwrap().len(), 3);
    manager
        .apply(task, "untopic", json!({"topic_id":third}))
        .await;
    assert_eq!(manager.get(task).await["topics"], before["topics"]);
    manager.apply(task, "untopic", json!({"topic_id":historical})).await;
    assert_eq!(
        manager.get(task).await["topics"],
        json!([{"id":topic,"title":"Delivery"}])
    );
    manager.apply(task, "untopic", json!({"topic_id":topic})).await;
    assert_eq!(manager.get(task).await["topics"], json!([]));
    let project = manager.ok("save_project", json!({"label":"Review notes"})).await;
    let mut draft = json!({
        "title":" Review notes ", "event_id":Uuid::new_v4(), "project_id":project["id"],
        "priority":"HIGH", "description":"<p>Confidential checklist</p>",
        "start_date":"2030-01-15", "due_date":"2030-01-14",
    });
    assert_eq!(manager.post("create", &draft).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    draft["due_date"] = json!("2030-01-17");
    let child = manager.ok("create", draft).await["id"].as_i64().unwrap();
    let created = manager.get(child).await;
    assert_eq!(created["description"], "<p>Confidential checklist</p>");
    assert_eq!(created["priority"], "HIGH");
    assert_eq!(created["events"][0]["snapshot"]["due_date"], "2030-01-17");
    assert_eq!(created["events"][0]["version"], created["lock_version"]);
    assert!(!created["events"].to_string().contains("Confidential checklist"));
    let inaccessible = json!({"id":child,"parent_id":private});
    assert_eq!(manager.post("preview", &inaccessible).await.0, StatusCode::FORBIDDEN);
    let preview = manager.ok("preview", json!({"id":child,"parent_id":parent})).await;
    manager.ok("move", json!({
        "id":child, "parent_id":parent, "event_id":Uuid::new_v4(),
        "preview_token":preview["preview_token"], "expected_lock_version":preview["lock_version"]
    })).await;
    assert_eq!(manager.get(child).await["parent_id"], parent);
    let detail = manager.ok("get", json!({"id":parent,"include_subtasks":true})).await;
    assert_eq!(detail["subtasks"][0]["id"], child);
    assert_eq!(detail["subtasks"][0]["title"], "Review notes");
    assert!(detail["subtasks"][0].get("description").is_none());
    let (status, error) = manager.post("preview", &json!({"id":parent,"parent_id":child})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["detail"], "project.parent_cycle");
    manager.reject(parent, "edit", json!({"title":"Invalid change","parent_id":child})).await;
    assert_eq!(manager.get(parent).await["title"], "Release preparation");
    manager.reject(child, "edit", json!({"parent_id":private})).await;
    assert_eq!(manager.get(child).await["parent_id"], parent);
    assert_eq!(detail["subtasks"][0]["can_write"], true);
    let project = manager.get(child).await["project_id"].clone();
    for destination in [Value::Null, json!(parent)] {
        let preview = manager.ok("preview", json!({"id":child,"parent_id":destination})).await;
        manager.apply(child, "move", json!({
            "parent_id":destination, "preview_token":preview["preview_token"]
        })).await;
        let moved = manager.get(child).await;
        assert_eq!(moved["parent_id"], destination);
        assert_eq!(moved["project_id"], project);
        let branch = manager.ok("get", json!({"id":parent,"include_subtasks":true})).await;
        assert_eq!(branch["subtasks"].as_array().unwrap().is_empty(), destination.is_null());
    }
    manager.apply(child, "edit", json!({"parent_id":null})).await;
    assert_eq!(manager.get(child).await["parent_id"], Value::Null);
    manager.apply(child, "edit", json!({"parent_id":parent,"title":"Updated notes"})).await;
    let updated = manager.get(child).await;
    assert_eq!(updated["parent_id"], parent);
    assert_eq!(updated["title"], "Updated notes");
    let state =
        json!({"catalog":"statuses","code":"REVIEW","label":"Synthetic review","position":25});
    assert_eq!(
        owner.post("configure", &state).await.0,
        StatusCode::FORBIDDEN
    );
    let config = manager.ok("configure", state.clone()).await;
    let version = "SELECT ctid::text FROM project_task_status WHERE code='REVIEW'";
    let before: String = sqlx::query_scalar(version).fetch_one(&pool).await.unwrap();
    assert_eq!(manager.ok("configure", state).await, config);
    let after: String = sqlx::query_scalar(version).fetch_one(&pool).await.unwrap();
    assert_eq!(before, after);
    owner
        .apply(
            private,
            "transition",
            json!({"status":"REVIEW","progress":42}),
        )
        .await;
    assert_eq!(owner.get(private).await["status_label"], "Synthetic review");
    owner
        .reject(
            private,
            "transition",
            json!({"status":"REVIEW","progress":100}),
        )
        .await;
    owner
        .reject(
            private,
            "attach",
            json!({"resource_uri":"no_such_service://invented"}),
        )
        .await;
    sqlx::query("UPDATE users SET is_active=false WHERE id=$1")
        .bind(owner.user_id)
        .execute(&pool)
        .await
        .unwrap();
    // Deactivation does not grant access to a private project.
    assert_eq!(
        manager.post("get", &json!({"id":private})).await.0,
        StatusCode::NOT_FOUND
    );
    server.abort();
    let _ = server.await;
}

async fn concurrent_edits(owner: &Session) -> i64 {
    let mut input = json!({"title":"Préparer un atelier", "event_id":Uuid::new_v4()});
    assert_eq!(
        owner.post("create", &input).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    input["project_id"] = owner.ok("save_project", json!({"label":"Workshop"})).await["id"].clone();
    let (a, b) = tokio::join!(owner.ok("create", input.clone()), owner.ok("create", input));
    assert_eq!(a["id"], b["id"]);
    let id = a["id"].as_i64().unwrap();
    let task = owner.get(id).await;
    assert_eq!(task["owner_user_id"], owner.user_id);
    assert_eq!(task["resource_uri"], format!("galaris://task/{id}"));
    assert_eq!(task["status"], "NEW");
    assert_eq!(task["priority"], "NORMAL");
    assert_eq!(task["progress"], 0);
    let mine = owner
        .ok("list", json!({"mine":true,"open":true,"page_size":500}))
        .await;
    assert_eq!(mine["total"], 1);
    assert_eq!(mine["items"][0]["id"], id);

    let left = owner
        .command(id, json!({"description":"<p>First draft</p>"}))
        .await;
    let right = owner
        .command(id, json!({"description":"<p>Second draft</p>"}))
        .await;
    assert_eq!(
        owner.post_profile("edit", &left, "obsolete").await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(owner.get(id).await["lock_version"], task["lock_version"]);
    let (l, r) = tokio::join!(owner.post("edit", &left), owner.post("edit", &right));
    let winner = match (l.0, r.0) {
        (StatusCode::OK, StatusCode::CONFLICT) => left,
        (StatusCode::CONFLICT, StatusCode::OK) => right,
        _ => panic!("Concurrent update results: {l:?} {r:?}"),
    };
    assert_eq!(owner.get(id).await["description"], winner["description"]);
    owner
        .apply(id, "edit", json!({"description":"<p>Published</p>"}))
        .await;
    let journal = &owner.get(id).await["events"];
    assert_eq!(
        journal
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["changes"]["description_changed"] == true)
            .count(),
        2
    );
    assert!(!journal.to_string().contains("draft"));
    assert!(!journal.to_string().contains("Published"));
    id
}

async fn rollup(owner: &Session, root: i64) {
    let branch = owner.create("Logistics", Some(root)).await;
    let a = owner.create("Book venue", Some(branch)).await;
    let b = owner.create("Arrange seats", Some(branch)).await;
    let c = owner.create("Invite speakers", Some(root)).await;
    owner
        .reject(root, "transition", json!({"status":"DONE"}))
        .await;
    owner.reject(root, "move", json!({"parent_id":a})).await;
    assert_eq!(owner.get(a).await["status"], "NEW");
    owner.apply(a, "transition", json!({"status":"CLOSED"})).await;
    let closed = owner.get(a).await;
    assert_eq!(closed["status"], "CLOSED");
    assert_eq!(closed["progress"], 100);
    owner.apply(a, "transition", json!({"status":"NEW"})).await;
    let reopened = owner.get(a).await;
    assert_eq!(reopened["status"], "NEW");
    assert_eq!(reopened["progress"], 0);
    for id in [a, b] {
        owner
            .apply(id, "transition", json!({"status":"DONE"}))
            .await;
    }
    owner
        .apply(
            c,
            "transition",
            json!({"status":"IN_PROGRESS","progress":40}),
        )
        .await;
    assert_eq!(owner.get(root).await["progress"], 80);
    owner.apply(c, "transition", json!({"status":"DONE"})).await;
    for id in [a, c, b] {
        owner
            .apply(id, "transition", json!({"status":"CLOSED"}))
            .await;
    }
    assert_eq!(owner.get(root).await["status"], "CLOSED");
    assert_eq!(owner.get(branch).await["status"], "CLOSED");
    let cause = owner.apply(b, "transition", json!({"status":"DONE"})).await;
    for id in [branch, root] {
        let task = owner.get(id).await;
        assert_eq!(task["status"], "DONE");
        assert!(
            task["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["cause_event_id"] == cause
                    && event["actor_user_id"] == owner.user_id
                    && event["version"] == task["lock_version"]
                    && event["snapshot"]["status"] == task["status"]
                    && event["snapshot"]["progress"] == task["progress"])
        );
    }
    owner.apply(a, "archive", json!({"archived":true})).await;
    owner
        .apply(
            b,
            "transition",
            json!({"status":"IN_PROGRESS","progress":37}),
        )
        .await;
    owner.apply(b, "archive", json!({"archived":true})).await;
    let preserved = owner.get(branch).await;
    assert_eq!(preserved["has_children"], false);
    assert_eq!(preserved["progress"], 37);
    assert_eq!(preserved["status"], "IN_PROGRESS");
}

fn share(user: &Session, edit: bool) -> Value {
    json!({"level":"private","can_write":false,
           "grants":[{"kind":"user","id":user.user_id,"can_write":edit}]})
}

async fn share_task_project(owner: &Session, task: i64, version: i32, mut policy: Value) {
    policy["id"] = owner.get(task).await["project_id"].clone();
    policy["expected_lock_version"] = json!(version);
    owner.ok("share_project", policy).await;
}

async fn moving_and_revocation(owner: &Session, colleague: &Session) {
    let source = owner.create("Shared project", None).await;
    let branch = owner.create("Venue", Some(source)).await;
    let leaf = owner.create("Access instructions", Some(branch)).await;
    let other = owner.create("Second location", Some(source)).await;
    let target = owner.create("Private destination", None).await;
    owner
        .apply(other, "transition", json!({"status":"DONE"}))
        .await;
    share_task_project(owner, source, 1, share(colleague, true)).await;
    assert_eq!(owner.get(leaf).await["project_id"], owner.get(source).await["project_id"]);
    assert_eq!(colleague.get(leaf).await["can_write"], true);
    colleague
        .reject(leaf, "transfer", json!({"owner_user_id":colleague.user_id}))
        .await;
    colleague.reject(leaf, "share", share(owner, true)).await;
    colleague
        .reject(other, "transition", json!({"status":"CLOSED"}))
        .await;
    let time = colleague
        .command(leaf, json!({"duration_minutes":35,"spent_on":"2026-03-09"}))
        .await;
    colleague.ok("time", time.clone()).await;
    colleague.ok("time", time.clone()).await;
    let mut altered = time.clone();
    altered["duration_minutes"] = json!(95);
    assert_eq!(
        colleague.post("time", &altered).await.0,
        StatusCode::CONFLICT
    );
    assert!(owner.post("time", &time).await.0.is_client_error());
    let mut different_action = colleague
        .command(leaf, json!({"title":"Other action"}))
        .await;
    different_action["event_id"] = time["event_id"].clone();
    assert!(
        colleague
            .post("edit", &different_action)
            .await
            .0
            .is_client_error()
    );
    assert_eq!(owner.get(source).await["total_minutes"], 35);
    assert_eq!(owner.get(leaf).await["minutes"], 35);

    let preview = owner
        .ok("preview", json!({"id":branch,"parent_id":target}))
        .await;
    assert_eq!(preview["inheritance_changes"], false);
    owner.apply(branch, "edit", json!({"title":"Updated venue"})).await;
    let stale = owner
        .command(branch, json!({"parent_id":target,"preview_token":preview["preview_token"]}))
        .await;
    assert_eq!(owner.post("move", &stale).await.0, StatusCode::CONFLICT);
    assert_eq!(owner.get(branch).await["parent_id"], source);
    let current = owner
        .ok("preview", json!({"id":branch,"parent_id":target}))
        .await;
    owner
        .apply(branch, "move", json!({"parent_id":target,"preview_token":current["preview_token"]}))
        .await;
    assert_eq!(owner.get(source).await["progress"], 100);
    assert_eq!(owner.get(target).await["total_minutes"], 35);
    assert_eq!(owner.get(source).await["total_minutes"], 0);
    let direct = colleague.get(branch).await;
    assert_eq!(direct["parent_id"], Value::Null);
    assert_eq!(direct["ancestors"], json!([]));
    assert_eq!(direct["events"][0]["changes"]["parent_change"], "reparented");
    for event in direct["events"].as_array().unwrap() {
        assert_ne!(event["snapshot"]["parent_id"], target);
        assert_ne!(event["changes"]["parent_id"], target);
    }
    assert!(!direct.to_string().contains("Private destination"));
    assert_eq!(colleague.get(leaf).await["can_write"], true);
    share_task_project(owner, source, 2, share(colleague, false)).await;
    assert_eq!(colleague.get(leaf).await["can_write"], false);
    colleague
        .reject(leaf, "edit", json!({"title":"Unwanted change"}))
        .await;
    let uri = format!("document://{}", Uuid::new_v4());
    let comment = colleague
        .command(
            leaf,
            json!({"content":"<p>Ready</p>","resource_uris":[uri]}),
        )
        .await;
    colleague.ok("comment", comment.clone()).await;
    let detail = owner.get(leaf).await;
    assert_eq!(detail["comments"][0]["content"], "<p>Ready</p>");
    assert_eq!(detail["attachments"][0]["resource_uri"], uri);
    assert_eq!(
        detail["attachments"][0]["comment_id"],
        detail["comments"][0]["id"]
    );

    share_task_project(
        owner, source, 3, json!({"level":"private","can_write":false,"grants":[]}),
    ).await;
    let denied = colleague.post("get", &json!({"id":leaf})).await;
    assert!(matches!(
        denied.0,
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
    ));
    assert!(!denied.1.to_string().contains("Access instructions"));
    assert!(
        colleague
            .post("comment", &comment)
            .await
            .0
            .is_client_error()
    );
    assert!(colleague.post("time", &time).await.0.is_client_error());
    let hidden = colleague
        .ok(
            "list",
            json!({"search":"Access instructions","page_size":10}),
        )
        .await;
    assert_eq!(hidden["total"], 0);
    assert_eq!(hidden["items"], json!([]));
}

async fn relations(owner: &Session, colleague: &Session) {
    let start = owner.create("Plan", None).await;
    let end = owner.create("Deliver", None).await;
    let review = owner.create("Review", None).await;
    let child = owner.create("Plan part", Some(start)).await;
    share_task_project(owner, start, 1, share(colleague, true)).await;
    colleague
        .reject(
            start,
            "link",
            json!({"target_id":end,"relation_type":"RELATED"}),
        )
        .await;
    owner
        .reject(
            start,
            "link",
            json!({"target_id":start,"relation_type":"RELATED"}),
        )
        .await;
    owner
        .reject(
            start,
            "link",
            json!({"target_id":child,"relation_type":"PRECEDES"}),
        )
        .await;
    for (forward, inverse) in [
        ("RELATED", "RELATED"),
        ("DUPLICATES", "DUPLICATED_BY"),
        ("BLOCKS", "BLOCKED_BY"),
        ("COPIED_TO", "COPIED_FROM"),
        ("PRECEDES", "FOLLOWS"),
    ] {
        let direct = json!({"target_id":end,"relation_type":forward});
        let reverse = json!({"target_id":start,"relation_type":inverse});
        let version = owner.get(end).await["lock_version"].as_i64().unwrap();
        let cause = owner.apply(start, "link", direct).await;
        let linked = owner.get(end).await;
        assert_eq!(linked["lock_version"], version + 1);
        assert_eq!(linked["events"][0]["cause_event_id"], cause);
        assert_eq!(linked["events"][0]["changes"], json!({"relation_type":inverse}));
        assert_eq!(
            owner.get(end).await["relations"][0]["relation_type"],
            inverse
        );
        assert_eq!(colleague.get(start).await["relations"], json!([]));
        owner.reject(end, "link", reverse.clone()).await;
        let version = owner.get(start).await["lock_version"].as_i64().unwrap();
        let cause = owner.apply(end, "unlink", reverse.clone()).await;
        let unlinked = colleague.get(start).await;
        assert_eq!(unlinked["lock_version"], version + 1);
        assert_eq!(unlinked["events"][0]["cause_event_id"], cause);
        assert_eq!(unlinked["events"][0]["changes"], json!({"relation_type":forward}));
        assert_eq!(owner.get(start).await["relations"], json!([]));
        owner.apply(end, "link", reverse.clone()).await;
        assert_eq!(
            owner.get(start).await["relations"][0]["relation_type"],
            forward
        );
        if forward != "PRECEDES" {
            owner.apply(end, "unlink", reverse).await;
        }
    }
    owner
        .apply(
            end,
            "link",
            json!({"target_id":review,"relation_type":"PRECEDES"}),
        )
        .await;
    owner
        .reject(
            review,
            "link",
            json!({"target_id":start,"relation_type":"PRECEDES"}),
        )
        .await;
    let preview = owner.ok("preview", json!({"id":start,"parent_id":end})).await;
    let command = owner.command(start, json!({"parent_id":end,"preview_token":preview["preview_token"]})).await;
    let (status, error) = owner.post("move", &command).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["detail"], "project.parent_dependency");
    assert_eq!(owner.get(start).await["parent_id"], Value::Null);
}

async fn project_selection(owner: &Session, other: &Session) {
    let a = owner.ok("save_project", json!({"label":"Alpha"})).await["id"].clone();
    let b = owner.ok("save_project", json!({"label":"Beta"})).await["id"].clone();
    owner.ok("save_project", json!({"id":b,"label":" Beta ","expected_lock_version":1})).await;
    assert_eq!(owner.ok("project", json!({"id":b})).await["lock_version"], 1);
    assert_eq!(
        other.post("select_project", &json!({"id":a})).await.0,
        StatusCode::NOT_FOUND
    );
    let parent = owner
        .ok(
            "create",
            json!({"title":"Parent","project_id":a,"event_id":Uuid::new_v4()}),
        )
        .await["id"]
        .clone();
    let child = owner
        .ok(
            "create",
            json!({"title":"Child","project_id":b,"parent_id":parent,
        "owner_user_id":other.user_id,"event_id":Uuid::new_v4()}),
        )
        .await["id"]
        .clone();
    assert_eq!(
        other.post("get", &json!({"id":child})).await.0,
        StatusCode::NOT_FOUND
    );
    let mut grant = share(other, false);
    grant["id"] = b.clone();
    grant["expected_lock_version"] = json!(1);
    owner.ok("share_project", grant).await;
    let projects = other.ok("projects", json!({})).await;
    let detail = other.ok("project", json!({"id":b})).await;
    assert_eq!(projects[0]["id"], b);
    let summary = &projects[0]["sharing"];
    assert_eq!(summary["grants"], detail["sharing"]["grants"]);
    assert_eq!(summary["grants"][0]["can_write"], false);
    assert!(summary.get("options").is_none());
    other.ok("select_project", json!({"id":b})).await;
    owner.ok("select_project", json!({"id":a})).await;
    let items = other
        .ok("list", json!({"project_id":b,"parent_id":0}))
        .await;
    assert_eq!(items["items"][0]["id"], child);
    assert_eq!(items["items"][0]["parent_id"], Value::Null);
    assert_eq!(items["items"][0]["can_write"], false);
    assert!(owner.ok("catalog", json!({})).await["projects"]
        .as_array().unwrap().iter().any(|p| p["id"] == a && p["current"] == true));
    assert_eq!(
        other.ok("catalog", json!({})).await["projects"][0]["current"],
        true
    );
    assert_eq!(
        owner
            .post("delete_project", &json!({"id":b,"expected_lock_version":2}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    owner
        .ok(
            "share_project",
            json!({"id":b,"expected_lock_version":2,"level":"private","grants":[]}),
        )
        .await;
    assert_eq!(other.ok("catalog", json!({})).await["projects"], json!([]));
    assert_eq!(other.ok("projects", json!({})).await, json!([]));
    assert_eq!(
        other.post("get", &json!({"id":child})).await.0,
        StatusCode::NOT_FOUND
    );
}

async fn attachment_roundtrip(pool: &PgPool, owner: &Session, colleague: &Session) {
    let root = crate::core::storage::configured_file_root().unwrap();
    sqlx::query("INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    let store: Uuid = sqlx::query_scalar("SELECT id FROM file_stores WHERE code='disk'")
        .fetch_one(pool).await.unwrap();
    if !root.join(".store-uuid").exists() {
        std::fs::write(root.join(".store-uuid"), store.to_string()).unwrap();
    }
    let id = owner.create("Attachment example", None).await;
    let url = format!("{}/{id}/uploads/attach", owner.base);
    let command = owner.command(id, json!({})).await;
    let form = || reqwest::multipart::Form::new()
        .text("command", command.to_string())
        .part("file", reqwest::multipart::Part::bytes(b"example".to_vec()).file_name("sample.txt"))
        .part("file", reqwest::multipart::Part::bytes(b"second".to_vec()).file_name("second.txt"));
    let denied = colleague.client.post(&url).bearer_auth(&colleague.token).multipart(form()).send().await.unwrap();
    assert!(denied.status().is_client_error());
    for _ in 0..2 {
        let response = owner.client.post(&url).bearer_auth(&owner.token).multipart(form()).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let detail = owner.get(id).await;
    let files = detail["attachments"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    let primary = files.iter().find(|row| row["name"] == "sample.txt").unwrap();
    let secondary = files.iter().find(|row| row["name"] == "second.txt").unwrap();
    let file = primary["id"].as_str().unwrap();
    let other = secondary["id"].as_str().unwrap();
    let url = format!("{}/{id}/attachments/{other}", owner.base);
    let bytes = owner.client.get(url).bearer_auth(&owner.token)
        .send().await.unwrap().bytes().await.unwrap();
    assert_eq!(bytes.as_ref(), b"second");
    owner.apply(id, "detach", json!({"attachment_id":other})).await;
    let download = format!("{}/{id}/attachments/{file}", owner.base);
    let read = |s: &Session| s.client.get(&download).bearer_auth(&s.token);
    let insights = |task: i64| colleague.client
        .get(format!("{}/{task}/attachments/{file}/insights", colleague.base))
        .bearer_auth(&colleague.token).send();
    assert_eq!(read(owner).send().await.unwrap().bytes().await.unwrap().as_ref(), b"example");
    assert_eq!(read(colleague).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let lookup = format!("{}/attachments/{file}", owner.base);
    let resolve = |s: &Session| s.client.get(&lookup).bearer_auth(&s.token);
    let source = resolve(owner).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(source["task_id"], id);
    assert_eq!(source["name"], "sample.txt");
    assert!(resolve(colleague).send().await.unwrap().json::<Value>().await.unwrap().is_null());
    let uri = format!("file://{file}");
    let target = owner.create("Reference destination", None).await;
    // A denied reference rolls back the complete comment, including earlier
    // valid aliases. Repeating a file still creates distinct links.
    let unavailable = format!("file://{}", Uuid::new_v4());
    owner.reject(target, "comment", json!({"content":"Mixed access","resource_uris":[uri,unavailable]})).await;
    let empty = owner.get(target).await;
    assert_eq!(empty["comments"], json!([]));
    assert_eq!(empty["attachments"], json!([]));
    owner.apply(target, "comment", json!({"content":"See file","resource_uris":[uri,uri]})).await;
    let comment = owner.get(target).await;
    let links = comment["attachments"].as_array().unwrap();
    assert_eq!(links.len(), 2);
    assert_ne!(links[0]["id"], links[1]["id"]);
    for link in links {
        assert_eq!(link["source_task_id"], id);
        assert_eq!(link["source_file_id"], file);
        assert_ne!(link["id"], file);
        assert_eq!(link["comment_id"], comment["comments"][0]["id"]);
        owner.apply(target, "detach", json!({"attachment_id":link["id"]})).await;
    }
    assert!(owner.get(target).await["attachments"].as_array().unwrap().is_empty());
    assert_eq!(read(owner).send().await.unwrap().status(), StatusCode::OK);
    let private = colleague.create("Unrelated task", None).await;
    colleague.reject(private, "attach", json!({"resource_uri":uri})).await;
    colleague.reject(private, "comment", json!({"content":"Unverified","resource_uris":[uri]})).await;
    assert!(colleague.get(private).await["comments"].as_array().unwrap().is_empty());
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (INSERT INTO titles(label,gender) VALUES('File reader','X') RETURNING id)
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,id,$2,'File','Reader' FROM title RETURNING id",
    ).bind(owner.user_id).bind(format!("reader-{}", Uuid::new_v4().simple()))
        .fetch_one(pool).await.unwrap();
    let uuid = Uuid::parse_str(file).unwrap();
    let transitions = || sqlx::query_as::<_, (String,Option<i32>,Option<i32>)>(
        "SELECT event_type,recipient_id,agent_id FROM dream_event_occurrences
         WHERE resource_key=$1 AND (agent_id=$2 OR recipient_id=$3) ORDER BY created_at,id")
        .bind(uuid).bind(agent).bind(colleague.user_id).fetch_all(pool);
    assert!(transitions().await.unwrap().is_empty());
    let agent_reads = || async {
        let mut db = pool.acquire().await.unwrap();
        crate::app::file_share::managed_metadata(&mut db, agent, &[uuid]).await.unwrap().contains_key(&uuid)
    };
    let policy = json!({"level":"private","can_write":false,"grants":[
        {"kind":"user","id":colleague.user_id,"can_write":false},
        {"kind":"agent","id":agent,"can_write":false}
    ]});
    let revoke = json!({"level":"private","can_write":false,"grants":[]});
    assert!(!agent_reads().await);
    share_task_project(owner, id, 1, policy.clone()).await;
    share_task_project(owner, target, 1, policy.clone()).await;
    let recipients = || sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT g.id,g.can_write FROM share_grants g JOIN projects p ON p.share_id=g.share_id
         JOIN project_tasks t ON t.project_id=p.id WHERE t.id=$1 ORDER BY g.agent_id NULLS FIRST",
    ).bind(id as i32).fetch_all(pool);
    let initial = recipients().await.unwrap();
    assert_eq!(initial.len(), 2);
    let mut revised = policy;
    revised["grants"][1]["can_write"] = json!(true);
    share_task_project(owner, id, 2, revised).await;
    assert_eq!(recipients().await.unwrap(), vec![initial[0], (initial[1].0, true)]);
    assert!(agent_reads().await);
    let mut db = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM file_agent_access WHERE file_id=$1").bind(uuid).execute(&mut *db).await.unwrap();
    sqlx::query("DELETE FROM file_user_access WHERE file_id=$1").bind(uuid).execute(&mut *db).await.unwrap();
    for _ in 0..2 {
        sqlx::query("SELECT refresh_file_access(ARRAY[$1::uuid])").bind(uuid).execute(&mut *db).await.unwrap();
    }
    db.commit().await.unwrap();
    assert!(agent_reads().await);
    let mut db = pool.begin().await.unwrap();
    assert!(crate::app::file_share::open_managed_file(&mut db, &root, agent, uuid).await.is_ok());
    db.commit().await.unwrap();
    colleague.reject(id, "attach", json!({"resource_uri":uri})).await;
    colleague.apply(private, "attach", json!({"resource_uri":uri})).await;
    owner.apply(target, "comment", json!({"content":"Shared","resource_uris":[uri]})).await;
    assert_eq!(insights(id).await.unwrap().status(), StatusCode::OK);
    share_task_project(owner, id, 3, revoke.clone()).await;
    let grants = transitions().await.unwrap();
    assert_eq!(grants.len(),2);
    assert!(grants.contains(&("file.access_gained".into(),Some(colleague.user_id),None)));
    assert!(grants.contains(&("file.access_gained".into(),None,Some(agent))));
    assert!(agent_reads().await);
    assert_eq!(read(colleague).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(insights(id).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(insights(target).await.unwrap().status(), StatusCode::OK);
    share_task_project(owner, target, 2, revoke).await;
    assert_eq!(insights(target).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(insights(private).await.unwrap().status(), StatusCode::OK);
    let fallback = resolve(colleague).send().await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(fallback["task_id"], private);
    let after = transitions().await.unwrap();
    assert_eq!(after.len(),3);
    assert!(after.contains(&("file.access_lost".into(),None,Some(agent))));
    assert!(!agent_reads().await);
    let mut db = pool.begin().await.unwrap();
    assert!(crate::app::file_share::open_managed_file(&mut db, &root, agent, uuid).await.is_err());
    db.commit().await.unwrap();
    let linked = &colleague.get(private).await["attachments"][0];
    assert_eq!(linked["source_task_id"], private);
    assert_eq!(linked["name"], "sample.txt");
    owner.apply(id, "comment", json!({"content":"Same task","resource_uris":[uri]})).await;
    assert_eq!(owner.get(id).await["attachments"][1]["name"], "sample.txt");
    owner.apply(id, "rename_attachment", json!({"attachment_id":file,"name":"updated.txt"})).await;
    assert_eq!(owner.get(id).await["attachments"][0]["name"], "updated.txt");
    owner.apply(id, "detach", json!({"attachment_id":file})).await;
    assert_eq!(read(owner).send().await.unwrap().status(), StatusCode::OK);
    let duplicate = owner.get(id).await["attachments"][0]["id"].clone();
    owner.apply(id, "detach", json!({"attachment_id":duplicate})).await;
    assert_eq!(read(owner).send().await.unwrap().status(), StatusCode::NOT_FOUND);
    let other = owner.get(target).await["attachments"][0]["id"].clone();
    owner.apply(target, "detach", json!({"attachment_id":other})).await;
    let retained = format!("{}/{private}/attachments/{file}", colleague.base);
    let read_copy = || colleague.client.get(&retained).bearer_auth(&colleague.token);
    assert_eq!(read_copy().send().await.unwrap().bytes().await.unwrap().as_ref(), b"example");
    colleague.apply(private, "detach", json!({"attachment_id":linked["id"]})).await;
    let final_rights = transitions().await.unwrap();
    assert!(final_rights.contains(&("file.access_lost".into(),Some(colleague.user_id),None)));
    let changes: Vec<String> = sqlx::query_scalar(
        "SELECT event_type FROM dream_event_occurrences WHERE resource_key=$1 AND
         event_type IN ('file.created','file.renamed') ORDER BY created_at")
        .bind(uuid).fetch_all(pool).await.unwrap();
    assert_eq!(changes, ["file.created", "file.renamed"]);
    assert_eq!(read_copy().send().await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(insights(private).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert!(resolve(colleague).send().await.unwrap().json::<Value>().await.unwrap().is_null());
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT deleted_at IS NOT NULL AND NOT EXISTS(SELECT FROM file_user_access WHERE file_id=$1)
         AND NOT EXISTS(SELECT FROM file_agent_access WHERE file_id=$1) FROM files WHERE id=$1",
    ).bind(uuid).fetch_one(pool).await.unwrap());

    let bulk = owner.create("Bulk attachment example", None).await;
    let command = owner.command(bulk, json!({})).await;
    let upload = format!("{}/{bulk}/uploads/attach", owner.base);
    for _ in 0..2 {
        let mut batch = reqwest::multipart::Form::new()
            .text("command", format!("{}{command}", " ".repeat(2_097_153)));
        for i in 0..21 {
            batch = batch.part(
                "file",
                reqwest::multipart::Part::bytes(vec![i]).file_name(format!("part-{i}.txt")),
            );
        }
        let response = owner
            .client
            .post(&upload)
            .bearer_auth(&owner.token)
            .multipart(batch)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(
        owner.get(bulk).await["attachments"]
            .as_array()
            .unwrap()
            .len(),
        21
    );
    let links: Vec<_> = (0..101)
        .map(|i| format!("https://example.invalid/{i}/{}", "x".repeat(4_097)))
        .collect();
    owner
        .apply(
            bulk,
            "comment",
            json!({"content":"See all links", "resource_uris":links}),
        )
        .await;
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM project_task_attachments WHERE task_id=$1 AND resource_uri=ANY($2)",
    )
    .bind(bulk as i32)
    .bind(&links)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(stored, 101);
    let page = owner
        .ok(
            "list",
            json!({"search":"Bulk attachment example","page_size":501}),
        )
        .await;
    assert_eq!(page["items"][0]["id"], bulk);
}

async fn agent_project_access(state: &AppState, user: i32) {
    use super::{Caller, execute};

    let pool = &state.pool;
    let agent: i32 = sqlx::query_scalar(
        "WITH title AS (
           INSERT INTO titles(label,gender) VALUES('Synthetic project coordinator','X') RETURNING id
         )
         INSERT INTO agents(user_id,title_id,code,first_name,last_name)
         SELECT $1,id,$2,'Synthetic','Coordinator' FROM title RETURNING id",
    )
    .bind(user)
    .bind(format!("project-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO connections(service_id,agent_id,singleton_key,active)
         SELECT id,$1,0,true FROM services WHERE code='project' RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();

    let project: i32 = sqlx::query_scalar(
        "WITH config AS (
           INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'project') RETURNING id
         ), access AS (
           INSERT INTO share_grants(id,share_id,agent_id,can_write)
           SELECT gen_random_uuid(),id,$2,true FROM config
         )
         INSERT INTO projects(label,owner_user_id,share_id)
         SELECT 'Synthetic shared project',$1,id FROM config RETURNING id",
    )
    .bind(user)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    let create = |approved| execute(
        state,
        Caller::agent(agent, approved),
        "create",
        json!({"project_id": project, "event_id": Uuid::new_v4(), "title": "Synthetic workshop"}),
        None,
    );
    assert_eq!(create(None).await.unwrap_err().status(), StatusCode::FORBIDDEN);
    let result = create(Some(connection)).await.unwrap();
    let read = || execute(state, Caller::agent(agent, None), "get", json!({"id": result["id"]}), None);
    let task = read().await.unwrap();
    assert_eq!(task["owner_agent_id"], agent);
    let mut tx = pool.begin().await.unwrap();
    let context = super::mcp::context(&mut tx, agent, Uuid::nil())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(context[0]["title"], "Synthetic workshop");
    tx.commit().await.unwrap();
    crate::app::mcp::exercise_project(pool, agent, connection, project).await;
    let mut tx = pool.begin().await.unwrap();
    assert!(
        super::mcp::context(&mut tx, agent, Uuid::nil())
            .await
            .unwrap()
            .is_none()
    );
    tx.commit().await.unwrap();
    assert_eq!(read().await.unwrap_err().status(), StatusCode::FORBIDDEN);
    assert_eq!(create(Some(connection)).await.unwrap_err().status(), StatusCode::FORBIDDEN);
}
