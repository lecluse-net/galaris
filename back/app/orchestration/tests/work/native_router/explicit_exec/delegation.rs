use super::*;
use crate::app::inference::embedded_anthropic::fixture;

pub(super) async fn serve(
    State(provider): State<Arc<Provider>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers.get("x-api-key").unwrap(), fixture::SECRET);
    assert_eq!(request["model"], fixture::EXECUTOR);
    assert_eq!(request["stream"], true);
    let last = request["messages"].as_array().unwrap().last().unwrap();
    let prompt = fixture::prompt(&last["content"]);
    assert!(prompt.contains("Answer the synthetic explicit work"));
    let tools = request["tools"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !tools.is_empty() {
        assert!(
            tools
                .iter()
                .any(|entry| entry["name"] == "mcp__galaris__work_run")
        );
        let target: i32 = prompt
            .split_once("Delegate to ")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let fields = json!({"agent_id":target,"label":"Synthetic contribution","objective":"<p>Answer the synthetic explicit work.</p>"});
        return fixture::message(
            fixture::EXECUTOR,
            1,
            json!({"type":"tool_use","id":"toolu_delegate","name":"mcp__galaris__work_run","input":{}}),
            json!({"type":"input_json_delta","partial_json":fields.to_string()}),
            "tool_use",
            (7, 3),
        );
    }
    let synthesis = prompt.contains("Delegate to ");
    assert_eq!(prompt.contains("Delegated results"), synthesis);
    assert_eq!(prompt.matches(ANSWER_BODY).count(), usize::from(synthesis));
    provider.started.add_permits(1);
    provider.release.acquire().await.unwrap().forget();
    fixture::message(
        fixture::EXECUTOR,
        if synthesis { 3 } else { 2 },
        json!({"type":"text","text":""}),
        json!({"type":"text_delta","text":ANSWER}),
        "end_turn",
        (7, 3),
    )
}
