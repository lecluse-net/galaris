use super::*;
use crate::app::services::team_directory::{self, PolicyMode, PolicySource};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_remembers_directory_decisions() {
    qualify_browser_decisions(
        Scenario::Direct(DirectoryRead::List),
        &[
            BrowserDecision::RememberApprove,
            BrowserDecision::RememberThenEdit,
        ],
    )
    .await;
    qualify_browser_decisions(
        Scenario::Direct(DirectoryRead::Members),
        &[BrowserDecision::RememberDeny],
    )
    .await;
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_agent_official_claude_deep_cancels_remembered_directory_before_dispatch() {
    qualify_browser_decisions(
        Scenario::Direct(DirectoryRead::Members),
        &[BrowserDecision::RememberThenCancel],
    )
    .await;
}

pub(super) async fn assert_local_rule(
    pool: &PgPool,
    room: &Room,
    connection: i32,
    read: DirectoryRead,
    approved: bool,
) {
    let expected = if approved { "enabled" } else { "disabled" };
    let saved: (String, bool) = sqlx::query_as(
        "SELECT state,enabled FROM public.connection_function_state
         WHERE connection_id=$1 AND capability_kind='tool' AND function_name=$2",
    )
    .bind(connection)
    .bind(read.name())
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(saved, (expected.into(), approved));
    let other = if read == DirectoryRead::List {
        DirectoryRead::Members
    } else {
        DirectoryRead::List
    };
    let untouched: Option<String> = sqlx::query_scalar(
        "SELECT state FROM public.connection_function_state
         WHERE connection_id=$1 AND capability_kind='tool' AND function_name=$2",
    )
    .bind(connection)
    .bind(other.name())
    .fetch_optional(pool)
    .await
    .unwrap();
    assert_eq!(
        untouched.as_deref(),
        (read == DirectoryRead::Members).then_some("disabled")
    );

    let mut db = pool.begin().await.unwrap();
    let (binding, mode, source) = team_directory::lock_policy_for(&mut db, room.agent_id, read)
        .await
        .unwrap();
    assert_eq!(binding.connection_id, connection);
    assert_eq!(source, PolicySource::Connection);
    assert_eq!(
        mode,
        if approved {
            PolicyMode::Enabled
        } else {
            PolicyMode::Disabled
        }
    );
    assert_eq!(
        team_directory::authorize_read(&mut db, room.agent_id, read)
            .await
            .is_ok(),
        approved
    );
    db.rollback().await.unwrap();
}

pub(super) async fn assert_decision(client: &Client, token: &str, review: &str, approved: bool) {
    let detail: Value = client
        .get(review)
        .bearer_auth(token)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["remembered"], true);
    assert_eq!(
        detail["selected_option_id"],
        if approved {
            "allow_always"
        } else {
            "deny_always"
        }
    );
    assert_eq!(detail["can_answer"], false);
    assert_eq!(detail["can_remember"], false);
}

pub(super) async fn edit_account_and_assert_no_resume(
    pool: &PgPool,
    connection: i32,
    deep: &DeepClaim,
    probe: &ProviderProbe,
    queue: &mut Queue,
    parked_traffic: (usize, usize),
    relation: &str,
) {
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
         VALUES($1,'services.management_scope','team')",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    assert_closed_without_resume(pool, deep, probe, queue, parked_traffic, relation).await;
}

pub(super) async fn assert_closed_without_resume(
    pool: &PgPool,
    deep: &DeepClaim,
    probe: &ProviderProbe,
    queue: &mut Queue,
    parked_traffic: (usize, usize),
    relation: &str,
) {
    queue.start();
    let (state, lease, reply): (String, Option<Uuid>, Option<Uuid>) = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let current: (String, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
                "SELECT state,lease_token,response_message_id FROM public.deep_submissions WHERE id=$1",
            ).bind(deep.submission_id).fetch_one(pool).await.unwrap();
            if current.0 != "waiting_approval" {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.expect("the changed account must close the parked submission without reading its directory");
    assert_eq!((state.as_str(), lease, reply), ("failed", None, None));
    assert!(!directory_read_waiting(pool, relation).await);
    assert_eq!(probe.traffic(), parked_traffic);
    assert_eq!(operations(pool, deep).await, (1, 1, 1, 1));
    let closed = decision(pool, deep).await;
    assert_eq!(closed.status, "invalidated");
    assert!(!closed.claimed && closed.encrypted_receipt.is_none());
}

pub(super) async fn cancel_remembered(client: &Client, token: &str, review: &str) {
    let before: Value = client
        .get(review)
        .bearer_auth(token)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before["status"], "approved");
    assert_eq!(before["can_cancel"], true);
    assert_eq!(before["can_answer"], false);
    let uri = format!("{review}/cancel");
    let response = client
        .post(&uri)
        .bearer_auth(token)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"cancelled":true})
    );
}

pub(super) async fn assert_cancelled_detail(client: &Client, token: &str, review: &str) {
    let response = client
        .get(review)
        .bearer_auth(token)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let detail: Value = response.json().await.unwrap();
    assert_eq!(detail["status"], "invalidated");
    assert_eq!(detail["selected_option_id"], "allow_always");
    assert_eq!(detail["remembered"], true);
    assert_eq!(detail["can_cancel"], false);
    assert_eq!(
        client
            .post(format!("{review}/cancel"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
}
