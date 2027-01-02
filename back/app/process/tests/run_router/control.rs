#[cfg(galaris_server)]
use std::time::Duration;

#[cfg(galaris_server)]
use crate::app::process::{scheduled_admission::admit, scheduled_worker};

use super::*;
#[cfg(galaris_server)]
use super::realtime::seed_definition;

#[cfg(galaris_server)]
#[path = "control/decision.rs"]
mod decision;
#[cfg(galaris_server)]
#[path = "control/events.rs"]
mod events;
#[path = "control/wait.rs"]
mod wait;
#[cfg(galaris_server)]
#[path = "control/activity.rs"]
mod activity;
#[cfg(galaris_server)]
#[path = "control/launch.rs"]
mod launch;
#[cfg(galaris_server)]
#[path = "control/retry.rs"]
mod retry;
#[cfg(galaris_server)]
#[path = "control/human.rs"]
mod human;

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_pause_resume_replays_and_keeps_terminal_run_immutable() {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(&pool, format!("process-control-owner-{marker}"), Some("PROCESS_LAUNCH")).await;
    let guest = user(&pool, format!("process-control-guest-{marker}"), Some("PROCESS_LAUNCH")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='PROCESS_READ'",
    )
    .bind(owner.role)
    .execute(&pool)
    .await
    .unwrap();
    let (agent, definition, share) = seed_definition(&pool, owner.id, &marker).await;
    let mut tx = pool.begin().await.unwrap();
    let run = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
        .await
        .unwrap().0;
    tx.commit().await.unwrap();

    let browser = ControlServer::start(&pool).await;
    let (http, root) = (&browser.http, &browser.root);
    let owner = owner.token(&browser.key);
    let guest_token = guest.token(&browser.key);
    let native = format!("{root}/internal/runs/{run}");
    let generic = format!("{root}/runs/{run}");
    let send = |token: &str, action: &str, key: Uuid, revision: u64| {
        http.post(format!("{native}/control"))
            .bearer_auth(token)
            .json(&json!({"action":action,"nodes":[],"command_key":key,"expected_revision":revision}))
            .send()
    };
    let read = |token: &str, url: &str| http.get(url).bearer_auth(token).send();
    let pause = Uuid::new_v4();
    assert_eq!(send(&guest_token, "pause", pause, 0).await.unwrap().status(), StatusCode::FORBIDDEN);
    let share_grant = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(share_grant).bind(share).bind(guest.id).execute(&pool).await.unwrap();
    assert_eq!(read(&guest_token, &generic).await.unwrap().status(), StatusCode::OK);
    assert_eq!(send(&guest_token, "pause", pause, 0).await.unwrap().status(), StatusCode::FORBIDDEN);
    sqlx::query("UPDATE public.share_grants SET can_write=true WHERE id=$1")
        .bind(share_grant).execute(&pool).await.unwrap();

    let expected_pause = json!({"run_id":run,"paused":true,"breakpoints":[],"debugger_revision":1});
    for _ in 0..2 {
        let response = send(&guest_token, "pause", pause, 0).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().await.unwrap(), expected_pause);
    }
    assert!(!scheduled_worker::step(&pool).await.unwrap());
    assert_eq!(send(&guest_token, "resume", pause, 0).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(send(&owner, "resume", Uuid::new_v4(), 0).await.unwrap().status(), StatusCode::CONFLICT);
    sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
        .bind(share_grant).execute(&pool).await.unwrap();
    assert_eq!(send(&guest_token, "pause", pause, 0).await.unwrap().status(), StatusCode::FORBIDDEN);
    let resume = Uuid::new_v4();
    let response = send(&owner, "resume", resume, 1).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.json::<Value>().await.unwrap()["debugger_revision"], 2);
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let started = read(&owner, &native).await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(started["status"], "running");
    assert_eq!(started["paused"], false);
    assert_eq!(started["debugger_revision"], 2);

    assert_eq!(send(&owner, "pause", Uuid::new_v4(), 2).await.unwrap().status(), StatusCode::OK);
    assert!(!scheduled_worker::step(&pool).await.unwrap());
    assert_eq!(send(&owner, "resume", Uuid::new_v4(), 3).await.unwrap().status(), StatusCode::OK);
    assert!(scheduled_worker::step(&pool).await.unwrap());
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let terminal = read(&owner, &generic).await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(terminal["status"], "success");
    assert_eq!(terminal["output"], json!({"amount":{"type":"int","value":12}}));
    assert_eq!(terminal["engine_metadata"]["native"]["debugger_revision"], 4);
    assert_eq!(send(&owner, "pause", Uuid::new_v4(), 4).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    let replay = send(&owner, "pause", pause, 0).await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(replay, expected_pause);
    let after = read(&owner, &generic).await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(after, terminal);

    browser.close().await;
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_breakpoints_stop_exact_frozen_occurrences_with_live_control_policy() {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(&pool, format!("process-breakpoint-owner-{marker}"), Some("PROCESS_LAUNCH")).await;
    let guest = user(&pool, format!("process-breakpoint-guest-{marker}"), Some("PROCESS_LAUNCH")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT roles.role_id,p.id FROM unnest($1::int[]) AS roles(role_id)
         CROSS JOIN public.privileges p WHERE p.code='PROCESS_READ'",
    )
    .bind(vec![owner.role, guest.role])
    .execute(&pool)
    .await
    .unwrap();
    let (agent, definition, share) = seed_definition(&pool, owner.id, &marker).await;
    let mut tx = pool.begin().await.unwrap();
    let run = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
        .await
        .unwrap().0;
    tx.commit().await.unwrap();
    sqlx::query(
        "UPDATE public.process_definitions
         SET bpmn_xml=replace(replace(bpmn_xml,'Start','NewStart'),'End','NewEnd'),revision=revision+1
         WHERE id=$1",
    )
    .bind(definition)
    .execute(&pool)
    .await
    .unwrap();
    let grant = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(grant).bind(share).bind(guest.id).execute(&pool).await.unwrap();

    let browser = ControlServer::start(&pool).await;
    let native = format!("{}/internal/runs/{run}", browser.root);
    let owner = owner.token(&browser.key);
    let guest = guest.token(&browser.key);
    let send = |token: &str, action: &str, nodes: &[&str], key: Uuid, revision: u64| {
        browser.http.post(format!("{native}/control"))
            .bearer_auth(token)
            .json(&json!({"action":action,"nodes":nodes,"command_key":key,"expected_revision":revision}))
            .send()
    };
    let inspect = |token: &str| browser.http.get(&native).bearer_auth(token).send();
    let inspect_owner = || async {
        inspect(&owner).await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap()
    };
    let queued = inspect_owner().await;
    assert_eq!(queued["can_control"], true);
    assert_eq!(queued["operational"]["available_actions"], json!(["pause", "cancel"]));
    let agenda_view = browser.http.get(format!("{native}?agent_id={agent}"))
        .bearer_auth(&owner).send().await.unwrap().error_for_status().unwrap()
        .json::<Value>().await.unwrap();
    assert_eq!(agenda_view["can_control"], true);
    assert_eq!(agenda_view["operational"]["available_actions"], json!(["pause", "cancel"]));
    let readonly = inspect(&guest).await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(readonly["can_control"], false);
    assert_eq!(readonly["operational"]["available_actions"], json!([]));
    assert_eq!(
        send(&guest, "breakpoints", &["Start"], Uuid::new_v4(), 0).await.unwrap().status(),
        StatusCode::FORBIDDEN,
    );
    let unknown = send(&owner, "breakpoints", &["NewEnd"], Uuid::new_v4(), 0).await.unwrap();
    assert_eq!(unknown.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(unknown.json::<Value>().await.unwrap()["detail"], "Unknown breakpoint node");

    sqlx::query("UPDATE public.share_grants SET can_write=true WHERE id=$1")
        .bind(grant).execute(&pool).await.unwrap();
    let configured = ["Start", "End", "Start"];
    let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
    let (one, two) = tokio::join!(
        send(&guest, "breakpoints", &configured, left, 0),
        send(&guest, "breakpoints", &configured, right, 0),
    );
    let (one, two) = (one.unwrap(), two.unwrap());
    let (winner, success, conflict) = if one.status().is_success() {
        (left, one, two)
    } else {
        (right, two, one)
    };
    assert_eq!(success.status(), StatusCode::OK);
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let receipt = success.json::<Value>().await.unwrap();
    assert_eq!(receipt, json!({"run_id":run,"paused":false,"breakpoints":["Start","End"],"debugger_revision":1}));
    let replay = send(&guest, "breakpoints", &configured, winner, 0)
        .await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(replay, receipt);
    assert_eq!(
        send(&guest, "breakpoints", &["End"], winner, 1).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY,
    );

    assert!(scheduled_worker::step(&pool).await.unwrap());
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let first = inspect_owner().await;
    assert_eq!(first["status"], "running");
    assert_eq!(first["operational"]["phase"], "paused");
    assert_eq!(first["operational"]["available_actions"], json!(["resume", "step", "cancel"]));
    assert_eq!(first["breakpoints"], json!(["Start","End"]));
    assert_eq!(first["debugger_revision"], 1);
    assert_eq!(first["total"], 1);
    assert_eq!(first["nodes"][0]["node_key"], "Start");
    assert_eq!(first["nodes"][0]["status"], "ready");
    assert_eq!(first["nodes"][0]["started_at"], Value::Null);
    assert!(!scheduled_worker::step(&pool).await.unwrap());
    sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
        .bind(grant).execute(&pool).await.unwrap();
    assert_eq!(inspect(&guest).await.unwrap().status(), StatusCode::NOT_FOUND);
    assert_eq!(
        send(&guest, "breakpoints", &configured, winner, 0).await.unwrap().status(),
        StatusCode::FORBIDDEN,
    );

    let resume_first = Uuid::new_v4();
    for _ in 0..2 {
        let resume = send(&owner, "resume", &[], resume_first, 1)
            .await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
        assert_eq!(resume["debugger_revision"], 2);
    }
    assert!(scheduled_worker::step(&pool).await.unwrap());
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let second = inspect_owner().await;
    assert_eq!(second["operational"]["phase"], "paused");
    assert_eq!(second["operational"]["available_actions"], json!(["resume", "step", "cancel"]));
    assert_eq!(second["total"], 2);
    assert_eq!(second["nodes"][0]["status"], "success");
    assert_eq!(second["nodes"][0]["id"], first["nodes"][0]["id"]);
    assert_eq!(second["nodes"][1]["node_key"], "End");
    assert_eq!(second["nodes"][1]["status"], "ready");
    assert_eq!(second["nodes"][1]["started_at"], Value::Null);
    assert!(!scheduled_worker::step(&pool).await.unwrap());

    send(&owner, "resume", &[], Uuid::new_v4(), 2)
        .await.unwrap().error_for_status().unwrap();
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let finished = inspect_owner().await;
    assert_eq!(finished["status"], "success");
    assert_eq!(finished["output"], json!({"amount":{"type":"int","value":12}}));
    assert_eq!(finished["can_control"], false);
    assert_eq!(finished["operational"]["available_actions"], json!([]));
    assert_eq!(finished["nodes"][1]["id"], second["nodes"][1]["id"]);
    assert_eq!(finished["nodes"][1]["status"], "success");
    let marking: Value = sqlx::query_scalar("SELECT engine_metadata->'native' FROM public.process_runs WHERE id=$1")
        .bind(run).fetch_one(&pool).await.unwrap();
    assert!(marking.get("breakpoint_skip").is_none());
    assert!(marking.get("breakpoint_hit").is_none());
    browser.close().await;
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_step_consumes_one_occurrence_under_live_rights_and_worker_contention() {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(&pool, format!("process-step-owner-{marker}"), Some("PROCESS_LAUNCH")).await;
    let viewer = user(&pool, format!("process-step-viewer-{marker}"), Some("PROCESS_LAUNCH")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='PROCESS_READ'",
    ).bind(owner.role).execute(&pool).await.unwrap();
    let (agent, definition, share) = seed_definition(&pool, owner.id, &marker).await;
    let mut tx = pool.begin().await.unwrap();
    let run = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
        .await.unwrap().0;
    tx.commit().await.unwrap();
    let grant = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(grant).bind(share).bind(viewer.id).execute(&pool).await.unwrap();

    let browser = ControlServer::start(&pool).await;
    let native = format!("{}/internal/runs/{run}", browser.root);
    let owner = owner.token(&browser.key);
    let viewer = viewer.token(&browser.key);
    let send = |token: &str, action: &str, nodes: &[&str], key: Uuid, revision: u64| {
        browser.http.post(format!("{native}/control"))
            .bearer_auth(token)
            .json(&json!({"action":action,"nodes":nodes,"command_key":key,"expected_revision":revision}))
            .send()
    };
    let inspect = || async {
        browser.http.get(format!("{native}?agent_id={agent}"))
            .bearer_auth(&owner).send().await.unwrap().error_for_status().unwrap()
            .json::<Value>().await.unwrap()
    };
    send(&owner, "breakpoints", &["Start","End"], Uuid::new_v4(), 0)
        .await.unwrap().error_for_status().unwrap();
    send(&owner, "pause", &[], Uuid::new_v4(), 1)
        .await.unwrap().error_for_status().unwrap();
    let paused = inspect().await;
    assert_eq!(paused["operational"]["available_actions"], json!(["resume", "step", "cancel"]));
    assert!(!scheduled_worker::step(&pool).await.unwrap());
    assert_eq!(
        send(&viewer, "step", &[], Uuid::new_v4(), 2).await.unwrap().status(),
        StatusCode::FORBIDDEN,
    );
    sqlx::query("UPDATE public.share_grants SET can_write=true WHERE id=$1")
        .bind(grant).execute(&pool).await.unwrap();

    let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
    let (one, two) = tokio::join!(
        send(&viewer, "step", &[], left, 2),
        send(&viewer, "step", &[], right, 2),
    );
    let (one, two) = (one.unwrap(), two.unwrap());
    let (winner, success, conflict) = if one.status().is_success() {
        (left, one, two)
    } else {
        (right, two, one)
    };
    assert_eq!(success.status(), StatusCode::OK);
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let receipt = success.json::<Value>().await.unwrap();
    assert_eq!(receipt, json!({"run_id":run,"paused":true,"breakpoints":["Start","End"],"debugger_revision":3}));
    sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
        .bind(grant).execute(&pool).await.unwrap();
    assert_eq!(
        send(&viewer, "step", &[], winner, 2).await.unwrap().status(),
        StatusCode::FORBIDDEN,
    );

    // Initialization only creates the first occurrence. The durable step can
    // be consumed by either worker but not by both.
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let initial = inspect().await;
    assert_eq!(initial["nodes"][0]["node_key"], "Start");
    assert_eq!(initial["nodes"][0]["started_at"], Value::Null);
    let (one, two) = tokio::join!(scheduled_worker::step(&pool), scheduled_worker::step(&pool));
    assert_ne!(one.unwrap(), two.unwrap());
    let after_step = inspect().await;
    assert_eq!(after_step["operational"]["phase"], "paused");
    assert_eq!(after_step["operational"]["available_actions"], json!(["resume", "step", "cancel"]));
    assert_eq!(after_step["total"], 2);
    assert_eq!(after_step["nodes"][0]["id"], initial["nodes"][0]["id"]);
    assert_eq!(after_step["nodes"][0]["status"], "success");
    assert_eq!(after_step["nodes"][1]["node_key"], "End");
    assert_eq!(after_step["nodes"][1]["status"], "ready");
    assert_eq!(after_step["nodes"][1]["started_at"], Value::Null);
    let replay = send(&owner, "step", &[], winner, 2)
        .await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(replay, receipt);
    assert!(!scheduled_worker::step(&pool).await.unwrap());

    // Resume honors the next breakpoint. Stepping from that actual hit
    // completes the same End occurrence without bypassing a different one.
    send(&owner, "resume", &[], Uuid::new_v4(), 3)
        .await.unwrap().error_for_status().unwrap();
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let hit = inspect().await;
    assert_eq!(hit["operational"]["phase"], "paused");
    assert_eq!(hit["debugger_revision"], 4);
    assert_eq!(hit["nodes"][1]["id"], after_step["nodes"][1]["id"]);
    assert_eq!(hit["nodes"][1]["started_at"], Value::Null);
    let final_step = Uuid::new_v4();
    let finish_receipt = send(&owner, "step", &[], final_step, 4)
        .await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let ended = inspect().await;
    assert_eq!(ended["status"], "success");
    assert_eq!(ended["output"], json!({"amount":{"type":"int","value":12}}));
    assert_eq!(ended["nodes"][1]["id"], hit["nodes"][1]["id"]);
    assert_eq!(ended["nodes"][1]["status"], "success");
    assert_eq!(ended["operational"]["available_actions"], json!([]));
    let replay = send(&owner, "step", &[], final_step, 4)
        .await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
    assert_eq!(replay, finish_receipt);
    assert_eq!(
        send(&owner, "step", &[], Uuid::new_v4(), 5).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    let occurrences: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.process_run_events WHERE run_id=$1 AND event_type='node.completed'",
    ).bind(run).fetch_one(&pool).await.unwrap();
    assert_eq!(occurrences, 2);
    browser.close().await;
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_process_cancel_confirms_only_local_stops_under_live_control_rights() {
    // The observation clock advances between reads, even for an immutable run.
    fn terminal_snapshot(mut run: Value) -> Value {
        let current = run["operational"].as_object_mut().unwrap();
        let observed = current.remove("observed_at").unwrap();
        let age = current.remove("seconds_since_activity").unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(observed.as_str().unwrap()).is_ok());
        assert!(age.as_f64().unwrap() >= 0.0);
        run
    }

    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(&pool, format!("process-cancel-owner-{marker}"), Some("PROCESS_LAUNCH")).await;
    let viewer = user(&pool, format!("process-cancel-viewer-{marker}"), Some("PROCESS_LAUNCH")).await;
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code='PROCESS_READ'",
    ).bind(owner.role).execute(&pool).await.unwrap();
    let (agent, definition, share) = seed_definition(&pool, owner.id, &marker).await;
    let grant = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_grants(id,share_id,user_id) VALUES($1,$2,$3)")
        .bind(grant).bind(share).bind(viewer.id).execute(&pool).await.unwrap();
    let browser = ControlServer::start(&pool).await;
    let owner = owner.token(&browser.key);
    let viewer = viewer.token(&browser.key);
    let cancel = |run: Uuid, token: &str| {
        browser.http.post(format!("{}/internal/runs/{run}/cancel", browser.root))
            .bearer_auth(token).send()
    };
    let inspect = |run: Uuid| {
        let browser = &browser;
        let owner = &owner;
        async move {
            browser.http.get(format!("{}/internal/runs/{run}?agent_id={agent}", browser.root))
                .bearer_auth(owner).send().await.unwrap().error_for_status().unwrap()
                .json::<Value>().await.unwrap()
        }
    };
    let launch = || async {
        let mut tx = pool.begin().await.unwrap();
        let run = admit(&mut tx, crate::app::process::scheduled_admission::Launch {
            agent, definition, key: format!("event:test:{}", Uuid::new_v4()),
            requester: None, automatic: false,
        })
            .await.unwrap().0;
        tx.commit().await.unwrap();
        run
    };

    let queued = launch().await;
    assert_eq!(inspect(queued).await["operational"]["available_actions"], json!(["pause","cancel"]));
    assert_eq!(cancel(queued, &viewer).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(inspect(queued).await["status"], "queued");
    let before_start = cancel(queued, &owner).await.unwrap().error_for_status().unwrap()
        .json::<Value>().await.unwrap();
    assert_eq!(before_start, json!({"id":queued,"status":"cancelled"}));
    assert!(!scheduled_worker::step(&pool).await.unwrap());
    let start_job: (String, bool) = sqlx::query_as(
        "SELECT j.status,r.started_at IS NULL FROM public.process_start_jobs j
         JOIN public.process_runs r ON r.id=j.run_id WHERE j.run_id=$1",
    ).bind(queued).fetch_one(&pool).await.unwrap();
    assert_eq!(start_job, ("cancelled".into(), true));
    let stopped = inspect(queued).await;
    assert_eq!(stopped["total"], 0);
    assert_eq!(stopped["operational"]["available_actions"], json!([]));
    let journal = stopped["events"].as_array().unwrap();
    assert_eq!(journal.iter().filter(|event| event["type"]=="run.cancelled").count(), 1);

    let running = launch().await;
    assert!(scheduled_worker::step(&pool).await.unwrap());
    assert!(scheduled_worker::step(&pool).await.unwrap());
    let step = browser.http.post(format!("{}/internal/runs/{running}/control", browser.root))
        .bearer_auth(&owner).json(&json!({"action":"step","expected_revision":0}))
        .send().await.unwrap();
    assert_eq!(step.status(), StatusCode::OK);
    let before = inspect(running).await;
    assert_eq!(before["operational"]["phase"], "paused");
    assert_eq!(before["operational"]["available_actions"], json!(["resume","step","cancel"]));
    assert_eq!(before["nodes"][0]["status"], "success");
    assert_eq!(before["nodes"][1]["status"], "ready");

    // A live lease must neither block cancellation nor claim that the
    // remote effect was physically stopped.
    sqlx::query("UPDATE public.process_runs SET engine_metadata=jsonb_set(engine_metadata,
        '{native,lease_until}',to_jsonb(now()+interval '1 hour')) WHERE id=$1")
        .bind(running).execute(&pool).await.unwrap();
    assert_eq!(inspect(running).await["operational"]["available_actions"], json!(["resume","step","cancel"]));
    assert_eq!(cancel(running, &viewer).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(inspect(running).await["event_cursor"], before["event_cursor"]);
    sqlx::query("UPDATE public.share_grants SET can_write=true WHERE id=$1")
        .bind(grant).execute(&pool).await.unwrap();

    let (one, two) = tokio::join!(cancel(running, &viewer), cancel(running, &owner));
    for reply in [one.unwrap(), two.unwrap()] {
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(reply.json::<Value>().await.unwrap(), json!({"id":running,"status":"cancelled"}));
    }
    let stopped = inspect(running).await;
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT engine_metadata->'remote_may_continue'='true'::jsonb FROM public.process_runs WHERE id=$1"
    ).bind(running).fetch_one(&pool).await.unwrap());
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(stopped["operational"]["phase"], "cancelled");
    assert_eq!(stopped["can_control"], false);
    assert_eq!(stopped["operational"]["available_actions"], json!([]));
    assert_eq!(stopped["operational"]["progress"]["cancelled"], 1);
    assert_eq!(stopped["output"], Value::Null);
    assert_eq!(stopped["nodes"][0], before["nodes"][0]);
    assert_eq!(stopped["nodes"][1]["id"], before["nodes"][1]["id"]);
    assert_eq!(stopped["nodes"][1]["status"], "cancelled");
    assert_eq!(stopped["nodes"][1]["started_at"], Value::Null);
    assert!(stopped["nodes"][1]["finished_at"].is_string());
    let journal = stopped["events"].as_array().unwrap();
    for kind in ["node.completed","engine.cancel.requested","engine.cancel.confirmed"] {
        assert_eq!(journal.iter().filter(|event| event["type"]==kind).count(), 1, "{kind}");
    }
    sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
        .bind(grant).execute(&pool).await.unwrap();
    assert_eq!(cancel(running, &viewer).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(!scheduled_worker::step(&pool).await.unwrap());
    assert_eq!(
        terminal_snapshot(inspect(running).await),
        terminal_snapshot(stopped)
    );

    let finished = launch().await;
    for _ in 0..3 {
        assert!(scheduled_worker::step(&pool).await.unwrap());
    }
    let success = inspect(finished).await;
    assert_eq!(success["output"], json!({"amount":{"type":"int","value":12}}));
    let replay = cancel(finished, &owner).await.unwrap().error_for_status().unwrap()
        .json::<Value>().await.unwrap();
    assert_eq!(replay, json!({"id":finished,"status":"success"}));
    assert_eq!(
        terminal_snapshot(inspect(finished).await),
        terminal_snapshot(success)
    );
    browser.close().await;
}

#[cfg(galaris_server)]
async fn disposable_database() -> PgPool {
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
    pool
}

#[cfg(galaris_server)]
struct ControlServer {
    http: Client,
    key: String,
    root: String,
    stop: CancellationToken,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

#[cfg(galaris_server)]
impl ControlServer {
    async fn start(pool: &PgPool) -> Self {
        let master = std::env::var("ENCRYPTION_MASTER_KEY")
            .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
        let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
        let key = params::auth_key(pool, &encryption).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/api/processes", listener.local_addr().unwrap());
        let stop = CancellationToken::new();
        let state = AppState {
            pool: pool.clone(),
            encryption: Some(encryption),
            secure_cookies: false,
            shutdown: stop.clone(),
        };
        let shutdown = stop.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, crate::app::process::routes().with_state(state))
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
        });
        crate::core::tls::install_default();
        let http = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        Self { http, key, root, stop, server }
    }

    async fn close(self) {
        self.stop.cancel();
        self.server.await.unwrap().unwrap();
    }
}
