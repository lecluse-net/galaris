use super::*;
use crate::app::orchestration::execution::{self, Context, wire};

/// Let the normal inference worker finish the dispatcher. Stop only the
/// reconciler until the pre-migration successor has been queued.
pub(super) async fn queue_dispatch(
    pool: &PgPool,
    key: &Arc<Encryption>,
    id: Uuid,
    stop: &CancellationToken,
    settle: &mut CancellationToken,
    worker: &mut tokio::task::JoinHandle<()>,
) {
    settle.cancel();
    (&mut *worker).await.unwrap();
    assert!(
        native_text::initial::claim(pool, id, Some(key))
            .await
            .unwrap()
    );
    native_text::historical::dispatched(pool, id).await;
    *settle = stop.child_token();
    *worker = tokio::spawn(native_text::serve(
        pool.clone(),
        Some(key.clone()),
        settle.clone(),
    ));
}

/// Retry a real failed, project-linked Rig execution. Start the Work scheduler
/// only after each change of permissions has committed. The inference worker
/// remains live throughout and would immediately use any admitted operation.
#[allow(clippy::too_many_arguments)]
pub(super) async fn project_retry(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    key: &Arc<Encryption>,
    provider: &Provider,
    owner: &str,
    reader: &str,
    manager: &str,
    role: i32,
    task: i32,
    work: Uuid,
) {
    let url = format!("{base}/{work}");
    let read = || {
        response(
            client.get(format!("{url}/full")).bearer_auth(reader),
            StatusCode::OK,
        )
    };
    let retry = |actor: &str, item: &Value| {
        client
            .post(format!("{url}/retry"))
            .bearer_auth(actor)
            .json(&json!({"expected_revision":item["revision"]}))
    };
    let archive = async |archived: bool| {
        sqlx::query("UPDATE project_tasks SET archived_at=CASE WHEN $2 THEN now() END WHERE id=$1")
            .bind(task)
            .bind(archived)
            .execute(pool)
            .await
            .unwrap();
    };
    let write_access = async |allowed: bool| {
        let changed = sqlx::query(
            "UPDATE share_grants g SET can_write=$2 FROM projects p
             JOIN project_tasks t ON t.project_id=p.id
             WHERE t.id=$1 AND g.share_id=p.share_id AND g.user_id=t.owner_user_id",
        )
        .bind(task)
        .bind(allowed)
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(changed.rows_affected(), 1);
    };
    let settle = async || {
        let stop = CancellationToken::new();
        let worker = tokio::spawn(native_text::serve(
            pool.clone(),
            Some(key.clone()),
            stop.clone(),
        ));
        let terminal = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let item = read().await;
                if matches!(item["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                    break item;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the scheduler must settle each retry");
        stop.cancel();
        worker.await.unwrap();
        terminal
    };

    provider.refuse.store(true, Ordering::SeqCst);
    provider.release.add_permits(1);
    native_text::historical::forced(pool, work).await;
    let mut failed = settle().await;
    assert_eq!(failed["status"], "ERROR", "{failed}");
    let original = attempts(pool, work).await;
    assert_eq!(original.len(), 2);
    assert_eq!(original[1].status, "ERROR");
    assert_eq!(physical_calls(pool, work).await, 1);

    archive(true).await;
    assert_eq!(
        retry(owner, &failed).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(read().await["revision"], failed["revision"]);
    archive(false).await;

    let set_privilege = async |code: &str, granted: bool| {
        let sql = if granted {
            "INSERT INTO role_privileges(role_id,privilege_id)
             SELECT $1,id FROM privileges WHERE code=$2"
        } else {
            "DELETE FROM role_privileges WHERE role_id=$1
             AND privilege_id=(SELECT id FROM privileges WHERE code=$2)"
        };
        let changed = sqlx::query(sql)
            .bind(role)
            .bind(code)
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1);
    };
    #[derive(Clone, Copy, PartialEq)]
    enum Revocation {
        Archive,
        ReadOnly,
        LegacyWithoutEdit,
        Manager,
    }
    for denied in [
        Revocation::Archive,
        Revocation::ReadOnly,
        Revocation::LegacyWithoutEdit,
        Revocation::Manager,
    ] {
        // The project owner can edit the task but needs separate authority
        // to restart a Work assigned to somebody else's agent.
        let token = if denied == Revocation::Manager {
            set_privilege("AGENT_MANAGE_ALL", true).await;
            manager
        } else {
            owner
        };
        let queued = response(retry(token, &failed), StatusCode::OK).await;
        assert_eq!(queued["status"], "DISPATCH");
        match denied {
            Revocation::LegacyWithoutEdit => {
                // Tickets issued before role pinning lack a selected role.
                let changed = sqlx::query(
                    "UPDATE work SET data=data#-'{native_retry,role_id}' WHERE id=$1
                       AND data#>'{native_retry,role_id}'=to_jsonb($2::integer)",
                )
                .bind(work)
                .bind(role)
                .execute(pool)
                .await
                .unwrap();
                assert_eq!(changed.rows_affected(), 1);
                set_privilege("WORK_EDIT", false).await;
            }
            Revocation::Manager => set_privilege("AGENT_MANAGE_ALL", false).await,
            Revocation::ReadOnly => write_access(false).await,
            Revocation::Archive => archive(true).await,
        }
        failed = settle().await;
        assert_eq!(failed["status"], "ERROR", "{failed}");
        assert_eq!(attempts(pool, work).await, original);
        assert_eq!(physical_calls(pool, work).await, 1);
        match denied {
            Revocation::LegacyWithoutEdit => set_privilege("WORK_EDIT", true).await,
            Revocation::Manager => {
                assert_eq!(
                    retry(manager, &failed).send().await.unwrap().status(),
                    StatusCode::NOT_FOUND
                );
            }
            Revocation::ReadOnly => {
                assert_eq!(
                    retry(owner, &failed).send().await.unwrap().status(),
                    StatusCode::FORBIDDEN
                );
                assert_eq!(read().await["revision"], failed["revision"]);
                write_access(true).await;
            }
            Revocation::Archive => archive(false).await,
        }
    }

    // Prove the same historical receipt was otherwise eligible for retry.
    response(retry(owner, &failed), StatusCode::OK).await;
    provider.release.add_permits(1);
    let done = settle().await;
    assert_eq!(done["status"], "SUCCESS", "{done}");
    assert_eq!(done["execution_result"]["result"], ANSWER);
    let after = attempts(pool, work).await;
    assert_eq!(after.len(), 3);
    assert_eq!(after[..2], original);
    assert_eq!(after[2].data["native_retry_of"], json!(original[1].id));
    assert_eq!(physical_calls(pool, work).await, 2);
}

/// The scheduler holds Work while checking whether the manager can still
/// approve this request. A concurrent control must let that check finish.
pub(super) async fn during_approval_poll<T>(
    pool: &PgPool,
    work: Uuid,
    wait: Uuid,
    action: impl Future<Output = T>,
) -> T {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM public.work WHERE id=$1 FOR NO KEY UPDATE")
        .bind(work)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let poll = async move {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                        AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("The control never reached the pending Work");
        assert!(
            crate::app::mcp::native::pending(&mut tx, wait)
                .await
                .expect("The control blocked the scheduler's approval check")
        );
        tx.commit().await.unwrap();
    };
    tokio::join!(poll, Box::pin(action)).1
}

pub(super) async fn read_only_controls(editor: &Context<'_>, viewer: &Context<'_>, run: Uuid) {
    let editable = approval_checks::snapshot(editor, run).await;
    let visible = approval_checks::snapshot(viewer, run).await;
    assert!(
        editable["status"]["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("stop"))
    );
    assert_eq!(visible["status"]["actions"], json!([]));
    let stop = wire::Command::try_from(json!({
        "version":1,"type":"command","request_id":Uuid::new_v4(),"execution_id":run,
        "expected_revision":visible["revision"],"action":"stop"
    }))
    .unwrap();
    assert_eq!(
        execution::command(viewer, stop).await.unwrap_err()["problem"]["code"],
        "forbidden"
    );
}

pub(super) async fn await_publication(viewer: &Context<'_>, run: Uuid) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let completed: bool =
                sqlx::query_scalar("SELECT status='completed' FROM llm_inferences WHERE id=$1")
                    .bind(run)
                    .fetch_one(viewer.pool)
                    .await
                    .unwrap();
            if completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the provider result precedes Work publication");
    let pending = approval_checks::snapshot(viewer, run).await;
    assert_eq!(pending["status"]["state"], "running");
    assert!(pending.get("latest").is_none());
    assert!(!pending.to_string().contains(ANSWER_BODY));
    pending["cursor"].clone()
}

pub(super) async fn refused_publication(viewer: &Context<'_>, run: Uuid, after: Value) {
    let read = wire::Get::try_from(json!({
        "version":1,"type":"get","request_id":Uuid::new_v4(),"execution_id":run
    }))
    .unwrap();
    assert_eq!(
        execution::get(viewer, read).await.unwrap_err()["problem"]["code"],
        "forbidden"
    );
    let reconnect = wire::Observe::try_from(json!({
        "version":1,"type":"observe","request_id":Uuid::new_v4(),"execution_id":run,"after":after
    }))
    .unwrap();
    let error = execution::observe(viewer, reconnect)
        .await
        .err()
        .expect("publication was refused");
    assert_eq!(error["problem"]["code"], "forbidden");
}

pub(super) async fn exercise(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    owner: &str,
    reader: &str,
    other: &str,
    provider: &Provider,
    work: Uuid,
) {
    // A previous paused connection can close before consuming its release.
    // The target call must remain in flight until the recovery command.
    provider.release.forget_permits(usize::MAX);
    let url = format!("{base}/{work}");
    let recovery = format!("{url}/recover-call");
    let activity = || {
        response(
            client
                .post(format!("{base}/activity"))
                .bearer_auth(owner)
                .header(CONTENT_TYPE, "application/json")
                .body(json!({"work_ids":[work]}).to_string()),
            StatusCode::OK,
        )
    };
    let launch = response(
        client.post(format!("{url}/run")).bearer_auth(owner),
        StatusCode::OK,
    )
    .await;
    assert_eq!(launch["status"], "EXEC");
    let wait_started = || async {
        tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
            .await
            .expect("an eligible model call started")
            .unwrap()
            .forget();
    };
    wait_started().await;
    let active = activity().await;
    assert_eq!(active[0]["call_recovery_supported"], true, "{active}");
    let run: Uuid = serde_json::from_value(active[0]["run_id"].clone()).unwrap();
    let command = |token: &str, run: Uuid, id: Uuid, version: u32| {
        client
            .post(&recovery)
            .bearer_auth(token)
            .header(CONTENT_TYPE, "application/json")
            .body(
                json!({"run_id":run,"request_id":id,"expected_control_version":version})
                    .to_string(),
            )
    };
    let id = Uuid::new_v4();
    for (token, target, version, status) in [
        (reader, run, 0, StatusCode::FORBIDDEN),
        (other, run, 0, StatusCode::NOT_FOUND),
        (owner, Uuid::new_v4(), 0, StatusCode::CONFLICT),
        (owner, run, 1, StatusCode::CONFLICT),
    ] {
        assert_eq!(
            command(token, target, id, version)
                .send()
                .await
                .unwrap()
                .status(),
            status
        );
    }
    let requested = response(command(owner, run, id, 0), StatusCode::OK).await;
    assert_eq!(
        requested,
        json!({"run_id":run,"request_id":id,"state":"requested","version":1})
    );
    assert_eq!(
        command(owner, run, Uuid::new_v4(), 0)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    wait_started().await;
    let accepted = response(command(owner, run, id, 0), StatusCode::OK).await;
    assert_eq!(
        accepted,
        json!({"run_id":run,"request_id":id,"state":"accepted","version":1})
    );
    assert_eq!(activity().await[0]["call_recovery"], accepted);
    assert_eq!(physical_calls(pool, work).await, 2);
    // Either the first connection closed locally or the remote is still
    // running. Let both finish; only the replacement may publish.
    provider.release.add_permits(2);
    let outcome = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let item = response(
                client.get(format!("{url}/full")).bearer_auth(owner),
                StatusCode::OK,
            )
            .await;
            if matches!(item["status"].as_str(), Some("SUCCESS" | "ERROR")) {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome["status"], "SUCCESS", "{outcome}");
    assert_eq!(outcome["execution_result"]["result"], ANSWER);
    let history = attempts(pool, work).await;
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].data["native_text"]["claim"]["driver"], "internal");
    check_terminal_events(pool, &history[1], &outcome["execution_result"]).await;
    let replacement: Uuid = sqlx::query_scalar(
        "SELECT second.id FROM public.llm_calls first
         JOIN public.llm_calls second ON second.inference_attempt_id=first.inference_attempt_id
           AND second.work_attempt_id=first.work_attempt_id AND second.agent_run_id=first.agent_run_id
         JOIN public.llm_call_events event ON event.call_id=second.id AND event.sequence=1
           AND event.payload#>'{request,manual_recovery_of}'=to_jsonb(first.id)
         WHERE first.work_id=$1 AND first.status='cancelled' AND first.finish_reason='manual_call_recovery'
           AND second.status='completed' AND second.system_prompt=''"
    ).bind(work).fetch_one(pool).await.unwrap();
    let trace =
        crate::app::inference::store::hydrate_trace(&mut *pool.acquire().await.unwrap(), replacement)
            .await
            .unwrap()
            .unwrap();
    assert!(
        trace["system_prompt"]
            .as_str()
            .unwrap()
            .contains("previous generation interrupted by the user")
    );
    assert_eq!(
        command(owner, run, id, 0).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(physical_calls(pool, work).await, 2);
}

pub(super) enum PausedTurn {
    Native,
    Project {
        task: i32,
        agent: i32,
        editor: i32,
        fallback: i32,
    },
    Text,
    Dispatched,
}

/// Drop the reconciler after a real provider call starts. The inference
/// worker is independent and can still commit the result under the live lease.
pub(super) async fn interrupt_projection(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    owner: &str,
    provider: &Provider,
    work: Uuid,
    worker: tokio::task::JoinHandle<()>,
) {
    provider.release.forget_permits(usize::MAX);
    let running = response(
        client.post(format!("{base}/{work}/run")).bearer_auth(owner),
        StatusCode::OK,
    )
    .await;
    assert_eq!(running["status"], "EXEC", "{running}");
    tokio::time::timeout(Duration::from_secs(15), provider.started.acquire())
        .await
        .expect("execution reached the provider")
        .unwrap()
        .forget();
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    provider.release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let recorded: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.work w
                 JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
                 WHERE w.id=$1 AND w.status='EXEC' AND w.lease_token=a.lease_token
                    AND a.data#>>ARRAY['agent_inference_receipts',a.data#>>'{native_text,inference_id}','status']='completed')",
            ).bind(work).fetch_one(pool).await.unwrap();
            if recorded { break; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("durable inference receipt before projection");
    assert_eq!(physical_calls(pool, work).await, 1);
    let changed = sqlx::query(
        "UPDATE public.work SET lease_expires_at=clock_timestamp()-interval '1 second'
         WHERE id=$1 AND status='EXEC' AND execution_result IS NULL",
    )
    .bind(work)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
}

pub(super) async fn check_restarted(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    owner: &str,
    work: Uuid,
) {
    let full = || {
        response(
            client.get(format!("{base}/{work}/full")).bearer_auth(owner),
            StatusCode::OK,
        )
    };
    let finished = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let item = full().await;
            assert_ne!(item["status"], "ERROR", "{item}");
            if item["status"] == "SUCCESS" {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("startup recovered the missed result");
    assert_eq!(finished["execution_result"]["result"], ANSWER);
    let before = attempts(pool, work).await;
    assert_eq!(before.len(), 2);
    let mut clock = crate::app::signals::WORK.clock(Duration::from_secs(30));
    clock.tick().await;
    for _ in 0..2 {
        let mut tx = pool.begin().await.unwrap();
        crate::core::websocket::notify(&mut tx, "work.wake", None, json!({"id":work}))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), clock.tick())
            .await
            .unwrap();
    }
    assert_eq!(full().await["revision"], finished["revision"]);
    assert_eq!(attempts(pool, work).await, before);
    assert_eq!(physical_calls(pool, work).await, 1);
}

pub(super) async fn pause_active(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    owner: &str,
    provider: &Provider,
    work: Uuid,
    kind: PausedTurn,
) {
    let text_only = matches!(kind, PausedTurn::Text);
    let dispatched = matches!(kind, PausedTurn::Dispatched);
    let url = format!("{base}/{work}");
    let command = |action: &str| {
        response(
            client.post(format!("{url}/{action}")).bearer_auth(owner),
            StatusCode::OK,
        )
    };
    let next_call = || async {
        tokio::time::timeout(Duration::from_secs(20), provider.started.acquire())
            .await
            .expect("an eligible model call started")
            .unwrap()
            .forget();
    };
    let wait_status = |expected: &'static str| {
        let url = &url;
        async move {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let value = response(
                        client.get(format!("{url}/full")).bearer_auth(owner),
                        StatusCode::OK,
                    )
                    .await;
                    assert_ne!(value["status"], "ERROR", "{value}");
                    if value["status"] == expected
                        && (expected != "DISPATCH" || value["paused"] == true)
                    {
                        break value;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .unwrap()
        }
    };
    provider
        .release
        .forget_permits(provider.release.available_permits());
    let launch = command("run").await;
    if dispatched {
        assert!(
            matches!(
                launch["status"].as_str(),
                Some("CREATE" | "DISPATCH" | "EXEC")
            ),
            "{launch}"
        );
    } else {
        assert_eq!(launch["status"], "EXEC");
    }
    next_call().await;
    assert_eq!(command("pause").await["paused"], true);
    let paused = wait_status("DISPATCH").await;
    assert_eq!(paused["paused"], true);
    assert_eq!(command("pause").await["revision"], paused["revision"]);
    assert_eq!(physical_calls(pool, work).await, 1 + i64::from(dispatched));
    let before = attempts(pool, work).await;
    assert_eq!(before[1].status, "CANCELLED");
    assert_eq!(before[1].data["native_text_only"] == true, text_only);
    if let PausedTurn::Project {
        task,
        agent,
        editor,
        fallback,
    } = kind
    {
        sqlx::query("UPDATE project_tasks SET archived_at=now() WHERE id=$1")
            .bind(task)
            .execute(pool)
            .await
            .unwrap();
        let denied = client
            .post(format!("{url}/resume"))
            .bearer_auth(owner)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let held = wait_status("DISPATCH").await;
        assert_eq!(held["revision"], paused["revision"]);
        assert_eq!(held["paused"], true);
        assert_eq!(attempts(pool, work).await, before);
        assert_eq!(physical_calls(pool, work).await, 1);
        sqlx::query("UPDATE project_tasks SET archived_at=NULL WHERE id=$1")
            .bind(task)
            .execute(pool)
            .await
            .unwrap();

        // The resume was authorized, but capacity is not yet available.
        // Moving the project grant to another assignment must not let the
        // worker silently switch roles. The same pause can be lifted later.
        let move_grant = async |from: i32, to: i32| {
            let changed = sqlx::query(
                "UPDATE role_privileges SET role_id=$2 WHERE role_id=$1
                 AND privilege_id=(SELECT id FROM privileges WHERE code='PROJECT_EDIT')",
            )
            .bind(from)
            .bind(to)
            .execute(pool)
            .await
            .unwrap();
            assert_eq!(changed.rows_affected(), 1);
        };
        let mut capacity = pool.begin().await.unwrap();
        native_text::occupy_agent_slot(&mut capacity, agent).await;
        let accepted = command("resume").await;
        assert_eq!(accepted["paused"], false);
        move_grant(editor, fallback).await;
        capacity.rollback().await.unwrap();
        let blocked = wait_status("DISPATCH").await;
        assert!(blocked["revision"].as_i64().unwrap() > accepted["revision"].as_i64().unwrap());
        assert_eq!(blocked["dispatch_result"], paused["dispatch_result"]);
        assert_eq!(attempts(pool, work).await, before);
        assert_eq!(physical_calls(pool, work).await, 1);
        move_grant(fallback, editor).await;
    }
    if dispatched {
        // A manual resume may release an agent's hold along with the user's.
        sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{pause_reasons}',$2) WHERE id=$1")
            .bind(work)
            .bind(json!(["user", format!("agent:1:{work}")]))
            .execute(pool)
            .await
            .unwrap();
    }
    let ready = command("resume").await;
    assert_eq!(ready["paused"], false);
    tokio::select! {
        _=next_call()=>{},
        terminal=wait_status("SUCCESS")=>panic!("Work settled before the resumed call: {terminal}"),
    }
    provider.release.add_permits(2);
    let finished = wait_status("SUCCESS").await;
    assert_eq!(finished["execution_result"]["result"], ANSWER);
    assert_eq!(finished["dispatch_result"], paused["dispatch_result"]);
    assert_eq!(
        finished["dispatch_result"]["decision_inference"].is_object(),
        dispatched
    );
    let after = attempts(pool, work).await;
    assert_eq!(after.len(), 3);
    assert_eq!(before, after[..2]);
    assert_ne!(after[1].lease_token, after[2].lease_token);
    for field in [
        "request_run_id",
        "model_id",
        "request_limit",
        "native_text_only",
    ] {
        assert_eq!(
            after[1].data["agent_run"][field],
            after[2].data["agent_run"][field]
        );
    }
    assert_eq!(physical_calls(pool, work).await, 2 + i64::from(dispatched));
}
