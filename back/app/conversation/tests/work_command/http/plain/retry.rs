use super::*;
use axum::{extract::Request, middleware::Next, response::Response};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_chat_http_plain_work_retries_failed_claude_turn() {
    serve_journey(Journey::Retry).await;
}

// Reject the SDK request before the gateway opens a provider call or tool.
// Fail again on the first manual retry to exercise a second recovery.
pub(super) fn gateway(fixture: &Arc<DispatcherFixture>) -> Router<AppState> {
    let routes = crate::app::inference::embedded_anthropic::routes();
    if !fixture.retry {
        return routes;
    }
    routes.layer(axum::middleware::from_fn_with_state(
        fixture.clone(),
        fail_before_call,
    ))
}

async fn fail_before_call(
    State(fixture): State<Arc<DispatcherFixture>>,
    request: Request,
    next: Next,
) -> Response {
    if request.uri().path().ends_with("/messages") && fixture.release.available_permits() == 0 {
        return (StatusCode::BAD_REQUEST, Json(json!({"type":"error","error":{
            "type":"invalid_request_error","message":"Synthetic failure before execution"
        }}))).into_response();
    }
    next.run(request).await
}

pub(super) async fn exercise(
    pool: &PgPool,
    source: &Source,
    client: &reqwest::Client,
    endpoint: &str,
    sender: &str,
    fixture: &DispatcherFixture,
    input: Uuid,
) {
    let base = endpoint.split_once("/api/chat/").unwrap().0;
    let mut notices = Vec::new();
    for number in 2..=4 {
        let result = tokio::time::timeout(Duration::from_secs(22), async {
            loop {
                if let Some(result) = completed(pool, input).await
                    && result.notified_attempt == number
                {
                    break result;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.unwrap_or_else(|_| panic!("missing notice for attempt {number}, phases {:?}", fixture.calls.lock().unwrap()));
        assert_eq!(result.attempt_count, number);
        assert_eq!(result.dispatch["decision"]["organization"], "tracked");
        assert_eq!(result.dispatch["decision"]["effort"], "high");
        assert!(!notices.contains(&result.notice));
        notices.push(result.notice);
        if number == 4 {
            assert_eq!(result.status, "SUCCESS");
            let reply: String = sqlx::query_scalar("SELECT text FROM messenger_messages WHERE id=$1")
                .bind(result.notice).fetch_one(pool).await.unwrap();
            assert!(reply.contains(ANSWER));
            break;
        }
        assert_eq!(result.status, "ERROR");
        assert_eq!(result.execution.unwrap()["metadata"]["inference_status"], "failed");
        let revision: i32 = sqlx::query_scalar("SELECT revision FROM work WHERE id=$1")
            .bind(result.work).fetch_one(pool).await.unwrap();
        let retry = || client.post(format!("{base}/api/work/{}/retry", result.work))
            .bearer_auth(sender).json(&json!({"expected_revision":revision}));
        if number == 2 {
            assert_eq!(retry().send().await.unwrap().status(), StatusCode::FORBIDDEN);
            sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
                SELECT $1,id FROM privileges WHERE code IN ('WORK_ACCESS','WORK_EDIT') ON CONFLICT DO NOTHING")
                .bind(source.role).execute(pool).await.unwrap();
        } else {
            fixture.release.add_permits(1);
        }
        let response = retry().send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{}", response.text().await.unwrap());
        assert_eq!(retry().send().await.unwrap().status(), StatusCode::CONFLICT);
    }
    let calls = fixture.calls.lock().unwrap();
    assert_eq!(calls.iter().filter(|&&p| p == Phase::Dispatch).count(), 1);
    assert_eq!(calls.iter().filter(|&&p| p == Phase::Execute).count(), 1);
}
