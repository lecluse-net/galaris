//! Exercise an authenticated Chat -> native Project mutation through the
//! execution facade. The original model turn must survive losing its worker.
use super::*;
use crate::app::{
    chat::execution_port::execution as facade,
    chat::execution_port::approval_checks as checks,
    inference::{
        rig::scripted::{Exchange, Reply, ScriptedRig},
    },
};
use futures_util::TryStreamExt;

const TITLE: &str = "Synthetic approval recovery";
const TOOL: &str = "project_create";
const CALL: &str = "call_approval_recovery";

async fn model(project: i32) -> ScriptedRig {
    let arguments = json!({"project_id":project,"title":TITLE});
    let prompt = format!("Create a task in project {project}");
    let uri = format!("galaris://project/{project}");
    let proposal = Exchange::new(
        move |request| {
            let Some(last) = request["messages"].as_array().and_then(|m| m.last()) else {
                return false;
            };
            last["role"] == "user"
                && last["content"].as_str().is_some_and(|text| {
                    text.lines().next() == Some(prompt.as_str()) && text.contains(&uri)
                })
                && request["tools"].as_array().is_some_and(|tools| {
                    tools.iter().any(|tool| tool["function"]["name"] == TOOL)
                })
        },
        Reply::Tool {
            id: CALL,
            name: TOOL,
            arguments: arguments.clone(),
        },
    );
    let continuation = Exchange::new(
        move |request| {
            let Some([.., assistant, result]) = request["messages"].as_array().map(Vec::as_slice)
            else {
                return false;
            };
            let Some([call]) = assistant["tool_calls"].as_array().map(Vec::as_slice) else {
                return false;
            };
            assistant["role"] == "assistant"
                && call["id"] == CALL
                && call["function"]["name"] == TOOL
                && call["function"]["arguments"].as_str()
                    .and_then(|args| serde_json::from_str::<Value>(args).ok())
                    .as_ref() == Some(&arguments)
                && result["role"] == "tool"
                && result["tool_call_id"] == CALL
        },
        Reply::Text(&["The task ", "was created."]),
    );
    ScriptedRig::start("chat-fixture-model", vec![proposal, continuation]).await
}

async fn control(ctx: &facade::Context<'_>, run: Uuid, action: &str) {
    let before = checks::snapshot(ctx, run).await;
    let request = facade::wire::Command::try_from(json!({
        "version":1,"type":"command","request_id":Uuid::new_v4(),"execution_id":run,
        "expected_revision":before["revision"],"action":action
    }))
    .unwrap();
    assert_eq!(
        facade::command(ctx, request).await.unwrap()["status"],
        "accepted"
    );
}

async fn recover(pool: &PgPool, run: Uuid) {
    let expired = sqlx::query(
        "UPDATE llm_inference_attempts SET lease_expires_at=clock_timestamp()-interval '1 second'
                 WHERE inference_id=$1 AND status='running'",
    )
    .bind(run)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(expired.rows_affected(), 1);
    InferenceStore::new(pool.clone())
        .recover_expired()
        .await
        .unwrap();
}

async fn contend_with_heartbeat(state: &AppState, room: Uuid, round: Uuid, wait: Uuid) {
    use crate::app::{messenger::native_reply, services::authorization_read::notifications};

    let mut heartbeat = state.pool.begin().await.unwrap();
    assert!(native_reply::lock_text_room(&mut heartbeat, room).await.unwrap());
    let mut delivery = state.pool.begin().await.unwrap();
    let sender: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *delivery)
        .await
        .unwrap();
    let key = state.encryption.as_deref().unwrap();
    let renew = async {
        // Wait for this exact sender to reach our room lock. If it already
        // holds the round, NOWAIT detects the cycle without a deadlock timeout.
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT pg_backend_pid()=ANY(pg_blocking_pids($1))",
            )
            .bind(sender)
            .fetch_one(&mut *heartbeat)
            .await
            .unwrap();
            if blocked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        sqlx::query("SELECT id FROM conversation_rounds WHERE id=$1 FOR NO KEY UPDATE NOWAIT")
            .bind(round)
            .fetch_one(&mut *heartbeat)
            .await
            .expect("Chat delivery blocked renewal of the round while waiting for its room");
        heartbeat.commit().await.unwrap();
    };
    timeout(Duration::from_secs(8), async {
        tokio::join!(renew, async {
            Box::pin(notifications::deliver_in_test(&mut delivery, key, wait)).await.unwrap();
        });
    })
    .await
    .unwrap();
    // Keep the original recovery path with a pending, undelivered proposal.
    delivery.rollback().await.unwrap();
}

pub(super) async fn journey(
    state: &AppState,
    signing: &str,
    base: &str,
    client: &reqwest::Client,
) {
    let pool = &state.pool;
    let room = Uuid::new_v4();
    let (user, email) = new_user(pool, &format!("chat-approval-{}", room.simple())).await;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("approval-{}", room.simple()))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges (role_id,privilege_id) SELECT $1,id FROM privileges
                 WHERE code IN ('CHAT_SEND','CHAT_ACCESS','PROJECT_ACCESS','PROJECT_EDIT','PERMISSION_DECIDE')")
        .bind(role).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    let project: i32 = sqlx::query_scalar(
        "WITH config AS (INSERT INTO share_configs(id,resource_kind,global_access)
             VALUES(gen_random_uuid(),'project',2) RETURNING id)
         INSERT INTO projects(label,owner_user_id,created_by,share_id)
         SELECT 'Synthetic approval',$1,$1,id FROM config RETURNING id",
    )
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap();
    let provider = model(project).await;
    let (agent, _, _, _) = create_room(pool, room, user, &provider.base_url).await;
    sqlx::query(
        "INSERT INTO services(code,label,description,connection_schema)
                 VALUES('project','Project','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH account AS (
            INSERT INTO connections(service_id,agent_id,active)
            SELECT id,$1,true FROM services WHERE code='project' RETURNING id
        ) INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
          SELECT id,'project_create',true,'ask' FROM account",
    )
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();
    let bearer = token(user, &email, role, signing);
    let actor = Actor::authenticate(state, &HeaderMap::new(), &bearer)
        .await
        .unwrap();
    let ctx = facade::Context {
        pool,
        actor: &actor,
        key: state.encryption.as_deref(),
    };
    let body = json!({"client_message_id":Uuid::new_v4(),
                    "text":format!("Create a task in project {project}"),
                    "object_uri":format!("galaris://project/{project}"),"expected_deep":false});
    let (status, result) = send(
        client,
        &format!("{base}/{room}/messages"),
        Some(&bearer),
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{result:?}");
    let (round, run) = queued(pool, room).await;
    let launch = || {
        let state = state.clone();
        tokio::spawn(async move {
            worker::execute(
                run,
                &InferenceStore::new(state.pool.clone()),
                &state.pool,
                state.encryption.as_deref(),
                &state.shutdown,
            )
            .await
            .unwrap()
        })
    };
    let first = launch();
    let wait: Uuid = timeout(Duration::from_secs(8), async {
        loop {
            if let Some(id) = sqlx::query_scalar(
                "SELECT id FROM service_action_authorizations
                    WHERE agent_id=$1 AND context_key=$2 AND status='pending'",
            )
            .bind(agent)
            .bind(format!("conversation:{round}:{run}"))
            .fetch_optional(pool)
            .await
            .unwrap()
            {
                break id;
            }
            assert!(
                !first.is_finished(),
                "The worker ended without requesting approval"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    provider.assert_calls(1);
    let before = checks::snapshot(&ctx, run).await;
    assert_eq!(before["status"]["state"], "waiting");
    assert_eq!(before["status"]["waits"][0]["operation_id"], json!(wait));
    let paid = &before["latest"]["result"]["usage"];
    assert_eq!(paid["model_calls"], 1);
    assert_eq!(paid["input_tokens"], 7);
    assert_eq!(paid["output_tokens"], 3);
    assert_eq!(paid, &before["usage"]);
    assert!(!before.to_string().contains(TITLE));
    // Abrupt process loss after the proposal was durably sealed. Leave the
    // independent business lease valid and expire only the inference lease.
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    Box::pin(contend_with_heartbeat(state, room, round, wait)).await;
    recover(pool, run).await;
    let recovered = checks::snapshot(&ctx, run).await;
    assert_eq!(before["status"]["waits"], recovered["status"]["waits"]);
    assert_ne!(before["revision"], recovered["revision"]);

    sqlx::query(
        "DELETE FROM role_privileges WHERE role_id=$1
                 AND privilege_id=(SELECT id FROM privileges WHERE code='PERMISSION_DECIDE')",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    let forbidden = facade::wire::Respond::try_from(json!({
        "version":1,"type":"respond","request_id":Uuid::new_v4(),"execution_id":run,
        "expected_revision":recovered["revision"],"wait_id":wait,
        "answer":{"kind":"approval","decision":"approve"}
    }))
    .unwrap();
    let failure = facade::respond(&ctx, forbidden).await.unwrap_err();
    assert_eq!(failure["problem"]["code"], "forbidden");
    sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
                 SELECT $1,id FROM privileges WHERE code='PERMISSION_DECIDE'",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    control(&ctx, run, "pause").await;
    let paused = checks::snapshot(&ctx, run).await;
    assert_eq!(paused["status"]["state"], "paused");
    assert_eq!(paused["status"]["waits"], before["status"]["waits"]);
    let accepted = checks::decide(&ctx, run, wait, true).await;
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM project_tasks WHERE project_id=$1")
        .bind(project)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    assert_eq!(count().await, 0);
    let replacement = launch();
    // At least one approval poll must run with a granted but paused batch.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    provider.assert_calls(1);
    assert!(!replacement.is_finished());
    assert_eq!(count().await, 0);
    assert_eq!(
        checks::snapshot(&ctx, run).await["status"]["state"],
        "paused"
    );
    // Hold only this fixture's synthetic provider during admission of the
    // next call. Lose the worker again, now after the real Project commit.
    let mut gate = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT p.id FROM llm_providers p JOIN llms m ON m.llm_provider_id=p.id
        JOIN llm_inferences i ON m.id=(i.request->>'llm_id')::integer
        WHERE i.id=$1 FOR SHARE OF p",
    )
    .bind(run)
    .fetch_one(&mut *gate)
    .await
    .unwrap();
    control(&ctx, run, "resume").await;
    timeout(Duration::from_secs(8), async {
        while count().await == 0 {
            assert!(
                !replacement.is_finished(),
                "The approved task was not created"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    replacement.abort();
    assert!(replacement.await.unwrap_err().is_cancelled());
    gate.rollback().await.unwrap();
    recover(pool, run).await;
    provider.assert_calls(1);
    assert_eq!(count().await, 1);
    // The creation event uses the approved operation ID. Read the committed
    // target before allowing a new worker to continue the provider dialogue.
    let task: i32 = sqlx::query_scalar(
        "SELECT t.id FROM project_tasks t JOIN project_task_events e ON e.task_id=t.id
         WHERE t.project_id=$1 AND t.title=$2 AND e.id=$3 AND e.event_type='create'
           AND e.actor_agent_id=$4",
    )
    .bind(project)
    .bind(TITLE)
    .bind(wait)
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    // A concurrent Chat reader may still hold the room when recovery
    // rechecks the tool scope. Contention must not revoke the approval.
    let mut reader = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM messenger_rooms WHERE id=$1 FOR KEY SHARE")
        .bind(room)
        .fetch_one(&mut *reader)
        .await
        .unwrap();
    let replacement = launch();
    timeout(Duration::from_secs(8), async {
        while !replacement.is_finished() {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                  AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *reader)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    reader.rollback().await.unwrap();
    timeout(Duration::from_secs(8), replacement)
        .await
        .unwrap()
        .unwrap();
    provider.assert_calls(2);
    let completed = checks::snapshot(&ctx, run).await;
    assert_eq!(completed["status"]["state"], "completed", "{completed:?}");
    let effects = completed["latest"]["result"]["effects"].as_array().unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0]["status"], "confirmed");
    assert_eq!(effects[0]["operation_id"], json!(wait));
    assert!(effects[0]["receipt_ref"].is_string());
    let follow = facade::wire::Observe::try_from(json!({
        "version":1,"type":"observe","request_id":Uuid::new_v4(),
        "execution_id":run,"after":before["cursor"]
    }))
    .unwrap();
    let replay: Vec<_> = timeout(
        Duration::from_secs(5),
        facade::observe(&ctx, follow).await.unwrap().try_collect(),
    )
    .await
    .unwrap()
    .unwrap();
    let results = replay
        .iter()
        .filter(|row| row["event"]["kind"] == "result")
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["event"]["result"], completed["latest"]["result"]);
    assert_ne!(
        results[0]["event"]["producer"],
        before["latest"]["producer"]
    );
    assert_eq!(replay.last().unwrap()["cursor"], completed["cursor"]);
    assert_eq!(
        facade::respond(&ctx, accepted.clone()).await.unwrap()["status"],
        "accepted"
    );
    sqlx::query(
        "DELETE FROM role_privileges WHERE role_id=$1
                 AND privilege_id=(SELECT id FROM privileges WHERE code='PERMISSION_DECIDE')",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        facade::respond(&ctx, accepted).await.unwrap_err()["problem"]["code"],
        "forbidden"
    );
    assert_eq!(count().await, 1);
    let billed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_calls WHERE conversation_round_id=$1")
            .bind(round)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(billed, 2);
    let requests = provider.finish().await.unwrap();
    let continuation = requests[1]["messages"].as_array().unwrap();
    let output = continuation.last().unwrap()["content"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(output).unwrap(), json!({"id":task}));
}
