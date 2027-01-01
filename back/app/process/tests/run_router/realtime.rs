use std::time::Duration;

use serde_json::{Value, json};
use sqlx::{Acquire, PgPool};
use tokio::{sync::mpsc, task::JoinHandle, time::timeout};

use crate::{
    app::process::{scheduled_admission::admit, scheduled_worker},
    core::websocket,
};

use super::*;

const BPMN: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1"><process id="Process" isExecutable="true">
    <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn",
      "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":12}}]}
    </g:workflow></extensionElements>
    <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables>
      <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></startEvent>
    <endEvent id="End"><extensionElements><g:variables>{"inputs":[],"outputs":["amount"]}</g:variables>
      <g:config>{"actor":"_launching_agent"}</g:config></extensionElements></endEvent>
    <sequenceFlow id="Next" sourceRef="Start" targetRef="End"/>
    </process></definitions>"#;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_schedule_delivers_committed_socketio_events_under_live_acl() {
    crate::subscribe_process_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(&pool, format!("process-socket-owner-{marker}"), Some("PROCESS_READ")).await;
    let viewer = user(&pool, format!("process-socket-viewer-{marker}"), Some("PROCESS_READ")).await;
    let (agent, definition, share) = seed_definition(&pool, owner.id, &marker).await;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await.unwrap();
    let shutdown = CancellationToken::new();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(encryption),
        secure_cookies: false,
        shutdown: shutdown.clone(),
    };
    let (router, io) = websocket::attach_with_wakeups(
        crate::app::process::routes().with_state(state.clone()),
        state,
        "https://app.example.invalid",
        &crate::WEBSOCKET_POLICIES,
        vec![scheduled_worker::wakeup(), crate::app::signals::wakeup()],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let stop = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
    });
    crate::core::tls::install_default();
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(40))
        .build()
        .unwrap();
    let owner_token = owner.token(&key);
    let viewer_token = viewer.token(&key);
    let mut allowed = BrowserSocket::connect(&http, &base, &owner_token).await;
    let mut scoped = BrowserSocket::connect(&http, &base, &viewer_token).await;
    let get = |id, token: &str| {
        http.get(format!("{base}/api/processes/runs/{id}"))
            .bearer_auth(token)
            .send()
    };

    let trigger = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    let mut attempt = tx.begin().await.unwrap();
    let rolled_back = admit(&mut attempt, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", trigger),
            requester: None, automatic: false,
        })
        .await
        .unwrap().0;
    // Calendar first releases the admission savepoint, then commits the
    // trigger receipt in the outer transaction.
    attempt.commit().await.unwrap();
    allowed.silent().await;
    tx.rollback().await.unwrap();
    assert_eq!(get(rolled_back, &owner_token).await.unwrap().status(), StatusCode::NOT_FOUND);
    allowed.silent().await;

    let mut tx = pool.begin().await.unwrap();
    let mut attempt = tx.begin().await.unwrap();
    let run = admit(&mut attempt, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", trigger),
            requester: None, automatic: false,
        })
        .await
        .unwrap().0;
    attempt.commit().await.unwrap();
    tx.commit().await.unwrap();
    allowed.received("create", run, "queued").await;
    scoped.silent().await;
    assert_eq!(get(run, &viewer_token).await.unwrap().status(), StatusCode::NOT_FOUND);

    let grant = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(grant).bind(share).bind(viewer.id).execute(&pool).await.unwrap();
    assert!(scheduled_worker::step(&pool).await.unwrap());
    allowed.received("update", run, "running").await;
    scoped.received("update", run, "running").await;
    let persisted = get(run, &viewer_token).await.unwrap().error_for_status().unwrap()
        .json::<Value>().await.unwrap();
    assert_eq!(persisted["status"], "running");

    sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
        .bind(grant).execute(&pool).await.unwrap();
    // Completing a node keeps the status and still invalidates the run.
    assert!(scheduled_worker::step(&pool).await.unwrap());
    allowed.received("update", run, "running").await;
    assert_eq!(get(run, &viewer_token).await.unwrap().status(), StatusCode::NOT_FOUND);
    scoped.silent().await;

    let mut tx = pool.begin().await.unwrap();
    assert_eq!(admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", trigger),
            requester: None, automatic: false,
        }).await.unwrap().0, run);
    tx.commit().await.unwrap();
    allowed.silent().await;

    assert!(scheduled_worker::step(&pool).await.unwrap());
    allowed.received("update", run, "success").await;
    scoped.silent().await;
    let persisted = get(run, &owner_token).await.unwrap().error_for_status().unwrap()
        .json::<Value>().await.unwrap();
    assert_eq!(persisted["status"], "success");
    assert_eq!(persisted["output"], json!({"amount":{"type":"int","value":12}}));

    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='PROCESS_LAUNCH'",
    ).bind(owner.role).execute(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let stopped = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
        .await.unwrap().0;
    tx.commit().await.unwrap();
    allowed.received("create", stopped, "queued").await;
    let stop = || http.post(format!("{base}/api/processes/internal/runs/{stopped}/cancel"))
        .bearer_auth(&owner_token).send();
    stop().await.unwrap().error_for_status().unwrap();
    allowed.received("update", stopped, "cancelled").await;
    scoped.silent().await;
    stop().await.unwrap().error_for_status().unwrap();
    allowed.silent().await;

    websocket::notify(
        &mut *pool.acquire().await.unwrap(),
        "process_run.update",
        None,
        json!({"id": run, "status": "success", "output": "synthetic private data"}),
    )
    .await
    .unwrap();
    allowed.silent().await;
    scoped.silent().await;

    drop((allowed, scoped));

    // REST notifications travel over this same listener without a room.
    // Only the commit can announce a returned receipt to the worker.
    let mut receipts = crate::app::signals::PROCESS_REST.clock(Duration::from_secs(30));
    receipts.tick().await;
    let mut tx = pool.begin().await.unwrap();
    crate::app::process::rest_activities::wake(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    assert!(timeout(Duration::from_millis(250), receipts.tick()).await.is_err());
    let mut tx = pool.begin().await.unwrap();
    crate::app::process::rest_activities::wake(&mut tx).await.unwrap();
    tx.commit().await.unwrap();
    timeout(Duration::from_secs(3), receipts.tick()).await.unwrap();

    // No browser owns the queue. A newly started worker recovers a previous
    // admission then accepts another committed trigger through LISTEN.
    let admit = || async {
        let mut tx = pool.begin().await.unwrap();
        let id = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
            .await.unwrap().0;
        tx.commit().await.unwrap();
        id
    };
    let recovered = admit().await;
    let stop = CancellationToken::new();
    let worker = tokio::spawn(scheduled_worker::serve(pool.clone(), stop.clone()));
    wait_for_result(&pool, recovered).await;
    let fresh = admit().await;
    wait_for_result(&pool, fresh).await;
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    io.close().await;
    shutdown.cancel();
    server.await.unwrap().unwrap();

    // Commit one transition in the listener gap. A new server pool and
    // scheduler must recover it without any of the old in-memory cursors.
    let interrupted = admit().await;
    assert!(scheduled_worker::step_selected(&pool, None, Some(interrupted)).await.unwrap());
    let replacement = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await.unwrap();
    let stop = CancellationToken::new();
    let ready = Arc::new(tokio::sync::Notify::new());
    let (_router, io) = websocket::attach_with_wakeups(
        axum::Router::new(),
        AppState { pool: replacement.clone(), encryption: None, secure_cookies: false, shutdown: stop.clone() },
        "https://app.example.invalid",
        &crate::WEBSOCKET_POLICIES,
        vec![scheduled_worker::wakeup(), crate::app::signals::wakeup(), websocket::Wakeup::Notice("test.ready", ready.clone())],
    );
    timeout(Duration::from_secs(5), ready.notified()).await.unwrap();
    let worker = tokio::spawn(scheduled_worker::serve(replacement.clone(), stop.clone()));
    wait_for_result(&replacement, interrupted).await;
    for _ in 0..2 {
        websocket::notify(&mut *pool.acquire().await.unwrap(), "process.wake", None, json!({"id":fresh}))
            .await.unwrap();
    }
    let after_reconnect = admit().await;
    wait_for_result(&replacement, after_reconnect).await;
    wait_for_result(&replacement, fresh).await;
    stop.cancel();
    worker.await.unwrap();
    io.close().await;
    assert!(!scheduled_worker::step_selected(&replacement, None, Some(fresh)).await.unwrap());
}

async fn wait_for_result(pool: &PgPool, id: Uuid) {
    timeout(Duration::from_secs(10), async {
        loop {
            let status: String = sqlx::query_scalar("SELECT status FROM process_runs WHERE id=$1")
                .bind(id).fetch_one(pool).await.unwrap();
            if status == "success" { break; }
            assert!(matches!(status.as_str(), "queued" | "running"), "{status}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("Process did not complete without a browser session");
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM process_node_runs WHERE run_id=$1 AND status='success'),
                (SELECT count(*) FROM process_variable_changes WHERE run_id=$1 AND origin='initial')",
    ).bind(id).fetch_one(pool).await.unwrap();
    assert_eq!(counts, (2, 1));
}

pub(super) async fn seed_definition(pool: &PgPool, owner: i32, marker: &str) -> (i32, i32, Uuid) {
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('galaris','Galaris','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    let share = Uuid::new_v4();
    sqlx::query_as(
        "WITH title AS (
             INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id
         ), agent AS (
             INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
             SELECT $1,$2,id,'Synthetic','Calendar Process' FROM title RETURNING id
         ), sharing AS (
             INSERT INTO public.share_configs(id,resource_kind) VALUES($3,'process') RETURNING id
         ), definition AS (
             INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,
                                                      bpmn_xml,share_id,share_kind)
             SELECT a.id,s.id,$1,'Synthetic live process',$1,$4,c.id,'process'
             FROM agent a CROSS JOIN sharing c CROSS JOIN public.services s
             WHERE s.code='galaris' RETURNING id,agent_id,share_id
         )
         SELECT agent_id,id,share_id FROM definition",
    )
    .bind(format!("realtime-process-{marker}"))
    .bind(owner)
    .bind(share)
    .bind(BPMN)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Real Engine.IO v4 polling with the Socket.IO default namespace.
struct BrowserSocket {
    notices: mpsc::UnboundedReceiver<Value>,
    poll: JoinHandle<()>,
}

impl BrowserSocket {
    async fn connect(http: &Client, base: &str, token: &str) -> Self {
        let endpoint = format!("{base}/socket.io/?EIO=4&transport=polling");
        let auth = format!("40{}", json!({
            "token": token,
            "events": ["process_run.create", "process_run.update"],
        }));
        let mut session = None;
        // The socket endpoint can start before its LISTEN connection.
        'retry: for _ in 0..20 {
            let opened = http.get(&endpoint).send().await.unwrap().error_for_status().unwrap()
                .text().await.unwrap();
            let engine: Value = serde_json::from_str(opened.strip_prefix('0').unwrap()).unwrap();
            let url = format!("{endpoint}&sid={}", engine["sid"].as_str().unwrap());
            http.post(&url).header("content-type", "text/plain;charset=UTF-8")
                .body(auth.clone()).send().await.unwrap().error_for_status().unwrap();
            loop {
                let packets = http.get(&url).timeout(Duration::from_secs(5))
                    .send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
                for packet in packets.split('\x1e') {
                    if packet.starts_with("40") {
                        session = Some(url);
                        break 'retry;
                    }
                    if packet.starts_with("44") {
                        assert!(packet.contains("Realtime temporarily unavailable"), "{packet}");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue 'retry;
                    }
                    if packet == "2" {
                        http.post(&url).header("content-type", "text/plain;charset=UTF-8")
                            .body("3").send().await.unwrap().error_for_status().unwrap();
                    }
                }
            }
        }
        let url = session.expect("Socket.IO namespace should connect");
        let (send, notices) = mpsc::unbounded_channel();
        let http = http.clone();
        let poll = tokio::spawn(async move {
            loop {
                let packets = http.get(&url).send().await.unwrap().error_for_status().unwrap()
                    .text().await.unwrap();
                for packet in packets.split('\x1e') {
                    if packet == "2" {
                        http.post(&url).header("content-type", "text/plain;charset=UTF-8")
                            .body("3").send().await.unwrap().error_for_status().unwrap();
                    } else if let Some(record) = packet.strip_prefix("42") {
                        let event: Value = serde_json::from_str(record).unwrap();
                        if event[0].as_str().is_some_and(|name| name.starts_with("process_run."))
                            && send.send(event).is_err()
                        {
                            return;
                        }
                    }
                }
            }
        });
        Self { notices, poll }
    }

    async fn received(&mut self, action: &str, run: Uuid, status: &str) {
        assert_eq!(
            timeout(Duration::from_secs(5), self.notices.recv()).await.unwrap(),
            Some(json!([format!("process_run.{action}"), {"data":{"id":run,"status":status}}])),
        );
    }

    async fn silent(&mut self) {
        assert!(timeout(Duration::from_millis(400), self.notices.recv()).await.is_err());
    }
}

impl Drop for BrowserSocket {
    fn drop(&mut self) {
        self.poll.abort();
    }
}
