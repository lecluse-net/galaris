use super::*;

#[tokio::test]
#[ignore = "requires isolated PostgreSQL, bundled Claude CLI and disposable SSH server"]
async fn claude_checkout_with_ssh_deep_console_enabled() -> Result<(), Box<dyn std::error::Error>> {
    journey(Scenario::Console(false)).await
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL, bundled Claude CLI and disposable SSH server"]
async fn claude_checkout_with_ssh_deep_console_approval() -> Result<(), Box<dyn std::error::Error>>
{
    journey(Scenario::Console(true)).await
}

pub(super) async fn provider(
    State((calls, _)): State<(Arc<AtomicUsize>, bool)>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    assert!(!body.to_string().contains("synthetic-secret"));
    if turn == 0 {
        directory_sse(
            turn,
            json!({"type":"tool_use","id":TOOL_USE,"name":"mcp__galaris__console_exec","input":{}}),
            json!({"type":"input_json_delta","partial_json":json!({"command":"printf x >> deep-marker && printf deep-ok","timeout_s":5}).to_string()}),
            "tool_use",
        )
    } else {
        assert_eq!(turn, 1);
        let receipt = body["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["type"] == "tool_result")
            .unwrap();
        assert_ne!(receipt["is_error"], true);
        assert!(receipt["content"].to_string().contains("deep-ok"));
        directory_sse(
            turn,
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":"Command completed."}),
            "end_turn",
        )
    }
}
