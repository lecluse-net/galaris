use super::*;
use std::sync::Mutex;

const DENIED: &str = "printf forbidden > denied-marker";
const ONCE: &str = "printf x >> single; printf 'allowed'; printf 'diagnostic' >&2; exit 7";
const SESSION: &str = "printf ready; IFS= read -r line; printf 'got:%s' \"$line\"; sleep 60";

#[tokio::test]
#[ignore = "requires isolated PostgreSQL, the pinned Claude Agent and the disposable OpenSSH fixture"]
async fn work_console_with_ssh_binds_approval_and_controls_to_one_work() {
    crate::core::tls::install_default();
    run_forced_claude_work("standard", Journey::Console).await;
}

pub(super) async fn serve(
    State(slot): State<Arc<Mutex<String>>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), SECRET);
    assert_eq!(request["model"], MODEL);
    assert_eq!(request["stream"], true);
    let mut state: Value = serde_json::from_str(&slot.lock().unwrap()).unwrap();
    let step = state["step"].as_u64().unwrap();
    // The CLI can append a progress reminder after the latest tool result.
    let last = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|message| message["role"] != "system")
        .unwrap();
    let text = if !matches!(step, 0 | 10) {
        assert_eq!(last["role"], "user");
        let block = last["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["type"] == "tool_result")
            .unwrap();
        assert_eq!(block["tool_use_id"], format!("toolu_cmd_{}", step - 1));
        block["content"]
            .as_str()
            .or_else(|| block["content"][0]["text"].as_str())
            .unwrap()
    } else {
        ""
    };
    assert!(!request.to_string().contains("synthetic-secret"));
    let reply = || serde_json::from_str::<Value>(text).expect("Console receipt");
    let (name, args) = match step {
        0 => ("console_exec", json!({"command":DENIED})),
        1 => {
            assert!(text.contains("declined"), "{text}");
            (
                "console_exec",
                json!({"command":ONCE, "cwd":"~/second-projet","timeout_s":5}),
            )
        }
        2 => {
            let result = reply();
            assert_eq!(result["status"], "failed");
            assert_eq!(result["exit_code"], 7);
            assert_eq!(result["stdout"], "allowed");
            assert_eq!(result["stderr"], "diagnostic");
            assert_eq!(result["cwd"], "second-projet");
            ("console_start", json!({"command":SESSION}))
        }
        3 => {
            let result = reply();
            assert_eq!(result["status"], "running");
            state["run"] = result["run_id"].clone();
            ("console_poll", json!({"run_id":state["run"]}))
        }
        4 => {
            let result = reply();
            assert_eq!(result["stdout"], "ready");
            assert_eq!(result["run_id"], state["run"]);
            state["cursor"] = result["cursor"].clone();
            (
                "console_write",
                json!({"run_id":state["run"], "data":"sample\n"}),
            )
        }
        5 => {
            assert_eq!(reply()["status"], "running");
            (
                "console_poll",
                json!({"run_id":state["run"],"cursor":state["cursor"]}),
            )
        }
        6 => {
            assert_eq!(reply()["stdout"], "got:sample");
            ("console_stop", json!({"run_id":Uuid::new_v4()}))
        }
        7 => {
            assert!(text.contains("Invalid Console"), "{text}");
            ("console_stop", json!({"run_id":state["run"]}))
        }
        8 => {
            let result = reply();
            assert_eq!(result["status"], "cancelled");
            state["stopped"] = result;
            ("console_stop", json!({"run_id":state["run"]}))
        }
        9 => {
            assert_eq!(reply(), state["stopped"]);
            ("", json!({}))
        }
        // A second Work by the same owner on the same connection cannot
        // read a session whose real ID it learned from the first Work.
        10 => ("console_poll", json!({"run_id":state["run"]})),
        11 => {
            assert!(text.contains("Invalid Console"), "{text}");
            (
                "console_exec",
                json!({"command":"printf x >> interrupted; sleep 40","timeout_s":55}),
            )
        }
        _ => panic!("Console operation repeated"),
    };
    state["step"] = json!(step + 1);
    *slot.lock().unwrap() = state.to_string();
    let declarations = request["tools"].as_array().unwrap();
    assert_eq!(declarations.len(), 6);
    assert!(declarations.iter().all(|tool| {
        tool["name"]
            .as_str()
            .unwrap()
            .starts_with("mcp__galaris__console_")
    }));
    tool_response(&request, step, name, args)
}

pub(super) async fn journey(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    token: &str,
    encryption: &Encryption,
    slot: Arc<Mutex<String>>,
) {
    let (connection, home) = crate::app::console::fixture::signed(pool, encryption, agent).await;
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
          VALUES($1,'console_write',true,'enabled'),($1,'console_stop',true,'enabled')",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    *slot.lock().unwrap() = json!({"step":0}).to_string();
    let objective = "Inspect a synthetic command.";
    let work = launch(client, base, agent, token, objective).await;
    let approvals = base.replace("/work", "/services/action-authorizations");
    let mut pending = [(DENIED, false), (ONCE, true), (SESSION, true)].into_iter();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let full = response(
                client.get(format!("{base}/{work}/full")).bearer_auth(token),
                StatusCode::OK,
            )
            .await;
            if matches!(
                full["status"].as_str(),
                Some("SUCCESS" | "ERROR" | "CANCELLED")
            ) {
                assert_eq!(
                    full["status"],
                    "SUCCESS",
                    "state={} {full}",
                    slot.lock().unwrap()
                );
                break;
            }
            let list = response(
                client
                    .get(format!("{approvals}?agent_id={agent}&status=pending"))
                    .bearer_auth(token),
                StatusCode::OK,
            )
            .await;
            if let Some(id) = list["items"][0]["id"].as_str() {
                let (command, approved) = pending.next().expect("Unexpected Console request");
                let detail = response(
                    client.get(format!("{approvals}/{id}")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(detail["can_answer"], true);
                let escaped = serde_json::to_string(command).unwrap();
                assert!(
                    detail["preview"].as_str().unwrap().contains(&escaped),
                    "{detail}"
                );
                assert!(!list.to_string().contains("denied-marker"));
                let accepted = response(
                    client
                        .post(format!("{approvals}/{id}/answer"))
                        .bearer_auth(token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(json!({"approved":approved,"remember":false}).to_string()),
                    StatusCode::OK,
                )
                .await;
                assert_eq!(accepted["accepted"], true);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Console did not finish, state={}", slot.lock().unwrap()));
    assert!(pending.next().is_none());
    assert_eq!(
        serde_json::from_str::<Value>(&slot.lock().unwrap()).unwrap()["step"],
        10
    );
    assert!(!home.join("denied-marker").exists());
    assert_eq!(
        std::fs::read(home.join("second-projet/single")).unwrap(),
        b"x"
    );
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
                  VALUES($1,'console_exec',true,'enabled')",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    let other = launch(client, base, agent, token, objective).await;
    let marker = home.join("interrupted");
    tokio::time::timeout(Duration::from_secs(20), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Second Work never reached the host");
    // Both leases expire after the write but before the receipt. An older
    // sealed refusal cannot be used to retry this unacknowledged effect.
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM work_attempts WHERE work_id=$1")
            .bind(other)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let before = count().await;
    let (lease, inference) = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT lease_token,(data#>>'{native_text,inference_id}')::uuid FROM work_attempts
         WHERE work_id=$1 AND status='CLAIMED' AND data ? 'native_pending_effect'",
    )
    .bind(other)
    .fetch_one(pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let expired = sqlx::query(
        "UPDATE work SET lease_expires_at=clock_timestamp()
            WHERE id=$1 AND lease_token=$2 AND status='EXEC'",
    )
    .bind(other)
    .bind(lease)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(expired.rows_affected(), 1);
    let lost = sqlx::query(
        "UPDATE llm_inference_attempts SET lease_expires_at=clock_timestamp()
            WHERE inference_id=$1 AND status='running'",
    )
    .bind(inference)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(lost.rows_affected(), 1);
    tx.commit().await.unwrap();
    crate::app::llm::store::InferenceStore::new(pool.clone())
        .recover_expired()
        .await
        .unwrap();
    let failed = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let full = response(
                client
                    .get(format!("{base}/{other}/full"))
                    .bearer_auth(token),
                StatusCode::OK,
            )
            .await;
            if full["status"] != "EXEC" {
                break full;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(failed["status"], "ERROR", "{failed}");
    response(
        client
            .post(format!("{base}/{other}/retry"))
            .bearer_auth(token)
            .header(CONTENT_TYPE, "application/json")
            .body(json!({"expected_revision":failed["revision"]}).to_string()),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(count().await, before);
    assert_eq!(std::fs::read(marker).unwrap(), b"x");
}
