use super::*;
use crate::app::{inference::embedded_anthropic::fixture, services::team_directory::WIRE_NAME};

pub(super) const CALL: &str = "toolu_synthetic_chat_directory";

fn receipt(request: &Value) -> Option<&Value> {
    request["messages"]
        .as_array()?
        .iter()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == CALL)
}

pub(super) fn feedback(request: &Value) -> &str {
    let result = receipt(request).expect("the directory call must reach the next model turn");
    assert_ne!(result["is_error"], true);
    result["content"]
        .as_str()
        .or_else(|| result["content"][0]["text"].as_str())
        .unwrap()
}

pub(super) async fn turn(
    State(provider): State<Arc<Provider>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let follow_up = receipt(&request).is_some();
    provider.seen.send(request).unwrap();
    if follow_up {
        // Let the test revoke the connection after the tool has executed but
        // before any response text can be delivered to the conversation.
        provider.release.notified().await;
        fixture::message(
            fixture::EXECUTOR,
            2,
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":REPLY}),
            "end_turn",
            (7, 3),
        )
    } else {
        fixture::message(
            fixture::EXECUTOR,
            1,
            json!({"type":"tool_use","id":CALL,"name":WIRE_NAME,"input":{}}),
            json!({"type":"input_json_delta","partial_json":"{}"}),
            "tool_use",
            (7, 3),
        )
    }
}
