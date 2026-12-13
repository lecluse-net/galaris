use super::*;

pub(super) const LIST_CALL: &str = "toolu_synthetic_directory_prefix";

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_resumes_members_ask_after_enabled_list() {
    qualify_browser_decisions(
        Scenario::ListThen(DirectoryRead::Members),
        &[
            BrowserDecision::Approve,
            BrowserDecision::Deny,
            BrowserDecision::RevokeListAfterApproval,
        ],
    )
    .await;
}

pub(super) struct RosterLock {
    pool: PgPool,
    sender: Mutex<Option<oneshot::Sender<Transaction<'static, Postgres>>>>,
}

impl RosterLock {
    pub(super) fn new(
        pool: PgPool,
        sender: oneshot::Sender<Transaction<'static, Postgres>>,
    ) -> Self {
        Self {
            pool,
            sender: Mutex::new(Some(sender)),
        }
    }

    pub(super) async fn acquire(&self, probe: &ProviderProbe) {
        {
            let requests = probe.generation.lock().unwrap();
            let (call, result) = list_pair(&requests[1]);
            assert_eq!(call["input"], json!({"search":probe.search,"limit":1}));
            assert_ne!(result["is_error"], true);
            let output = result["content"]
                .as_str()
                .or_else(|| result["content"][0]["text"].as_str())
                .unwrap();
            let listing: Value = serde_json::from_str(output).unwrap();
            assert_eq!(listing["items"][0]["id"], probe.team_id);
        }
        let sender = self.sender.lock().unwrap().take().unwrap();
        let mut tx = self.pool.begin().await.unwrap();
        sqlx::query(if probe.read == DirectoryRead::Agents {
            "LOCK TABLE public.agent_teams IN ACCESS EXCLUSIVE MODE NOWAIT"
        } else {
            "LOCK TABLE public.team_users IN ACCESS EXCLUSIVE MODE NOWAIT"
        })
        .execute(&mut *tx)
        .await
        .unwrap();
        assert!(sender.send(tx).is_ok());
    }
}

pub(super) fn sealed_list(
    encryption: &Encryption,
    deep: &DeepClaim,
    waiting: &Value,
    probe: &ProviderProbe,
) -> String {
    let prefix = &waiting["list_prefix"];
    assert_eq!(prefix["format"], "galaris.claude-list-prefix/v1");
    assert_eq!(prefix["calls"], 1);
    let prefix = Checkpoint::read_encrypted(
        prefix["checkpoint"].as_str().unwrap(),
        encryption,
        deep.driver.code(),
        &deep.submission_id.to_string(),
    )
    .unwrap()
    .into_value();
    let journal = prefix["data"]["rust_effect_journal"]["effects"]
        .as_array()
        .unwrap();
    assert_eq!(journal.len(), 1);
    let listed = &journal[0];
    assert_eq!(listed["tool_call_id"], LIST_CALL);
    assert_eq!(listed["tool_name"], DirectoryRead::List.name());
    assert_eq!(
        listed["arguments"],
        json!({"search":probe.search,"limit":1})
    );
    assert_eq!(listed["status"], "completed");
    let content = listed["receipt"]["content"].as_str().unwrap();
    let page: Value = serde_json::from_str(content).unwrap();
    assert_eq!(page["items"][0]["id"], probe.team_id);
    content.to_owned()
}

fn list_pair(request: &Value) -> (&Value, &Value) {
    let blocks: Vec<_> = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .collect();
    let calls: Vec<_> = blocks
        .iter()
        .copied()
        .filter(|block| block["type"] == "tool_use" && block["id"] == LIST_CALL)
        .collect();
    let replies: Vec<_> = blocks
        .into_iter()
        .filter(|block| block["type"] == "tool_result" && block["tool_use_id"] == LIST_CALL)
        .collect();
    let [call] = calls.as_slice() else {
        panic!("expected one List tool call")
    };
    let [result] = replies.as_slice() else {
        panic!("expected one List tool result")
    };
    assert_eq!(call["name"], DirectoryRead::List.wire_name());
    (call, result)
}

pub(super) fn assert_list_pair(continuation: &Value, probe: &ProviderProbe, receipt: &str) {
    let (call, result) = list_pair(continuation);
    assert_eq!(call["input"], json!({"search":probe.search,"limit":1}));
    assert_ne!(result["is_error"], true);
    let content = &result["content"];
    assert!(
        content == receipt || content == &json!([{"type":"text","text":receipt}]),
        "the resumed provider request must preserve the exact sealed List receipt"
    );
}

pub(super) async fn revoke_list(pool: &PgPool, connection: i32) {
    let revoked = sqlx::query(
        "UPDATE public.connection_function_state SET state='disabled',enabled=false
         WHERE connection_id=$1 AND function_name='team_list' AND state='enabled'",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(revoked.rows_affected(), 1);
}

pub(super) async fn assert_revoked(
    pool: &PgPool,
    deep: &DeepClaim,
    probe: &ProviderProbe,
    parked_traffic: (usize, usize),
) {
    let (state, lease, reply) = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let state: (String, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
                "SELECT state,lease_token,response_message_id FROM public.deep_submissions WHERE id=$1",
            ).bind(deep.submission_id).fetch_one(pool).await.unwrap();
            if !matches!(state.0.as_str(), "running" | "waiting_approval") {
                break state;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("revoking List after the human decision should close the parked submission");
    assert_eq!((state.as_str(), lease, reply), ("failed", None, None));
    assert_eq!(probe.traffic(), parked_traffic);
    assert!(
        !directory_read_waiting(
            pool,
            if probe.read == DirectoryRead::Agents {
                "public.agent_teams"
            } else {
                "public.team_users"
            }
        )
        .await
    );
    assert_eq!(tool_uses(pool, deep).await, 2);
    let decided = decision(pool, deep).await;
    assert_eq!(decided.capability_name, probe.read.name());
    assert!(!decided.claimed && decided.encrypted_receipt.is_none());
    assert_eq!(operations(pool, deep).await, (1, 1, 2, 1));
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_resumes_agents_ask_after_enabled_list() {
    qualify_browser_decisions(
        Scenario::ListThen(DirectoryRead::Agents),
        &[
            BrowserDecision::Approve,
            BrowserDecision::Deny,
            BrowserDecision::RevokeListAfterApproval,
        ],
    )
    .await;
}
