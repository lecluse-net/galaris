//! Rig executes text leaves. A leaf with tools uses the pinned client and
//! the application's real MCP server. Only their common model is synthetic.
use super::*;
use embedded_anthropic::fixture;

pub(super) async fn serve(
    State((observed, scenario)): State<(Arc<Mutex<Vec<Value>>>, Scenario)>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> axum::response::Response {
    assert_eq!(headers["x-api-key"], fixture::SECRET);
    assert_eq!(request["model"], fixture::EXECUTOR);
    let messages = request["messages"].as_array().unwrap();
    let last = &messages.last().unwrap()["content"];
    let receipt = last
        .as_array()
        .and_then(|blocks| blocks.iter().find(|block| block["type"] == "tool_result"));
    let tools: Vec<&str> = request["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| {
            tool["name"]
                .as_str()
                .unwrap()
                .strip_prefix("mcp__galaris__")
                .unwrap()
        })
        .collect();
    let mut calls = observed.lock().unwrap();
    let step = calls.len();
    let context = request.to_string();
    let response = if scenario == Scenario::Series && tools == ["file_create"] {
        assert!(context.contains("<collection_item>"));
        if let Some(receipt) = receipt {
            let page: Value = serde_json::from_str(fixture::prompt(&receipt["content"])).unwrap();
            assert!(page["uri"].as_str().unwrap().starts_with("file://"));
            fixture::answer(fixture::EXECUTOR, step, "Synthetic leaf result")
        } else {
            fixture::propose(
                fixture::EXECUTOR,
                step,
                "mcp__galaris__file_create",
                json!({"path":"file://","name":format!("item-{step}.txt"),"content":"Synthetic result"}),
            )
        }
    } else if tools.contains(&"file_create") {
        assert_eq!(tools.len(), 2);
        assert!(tools.contains(&"file_read"));
        if let Some(receipt) = receipt {
            let page: Value = serde_json::from_str(fixture::prompt(&receipt["content"])).unwrap();
            assert!(page["uri"].as_str().unwrap().starts_with("data://"));
            // A valid inventory cannot authorize an unrelated return URI.
            let answer = if scenario == Scenario::InvalidDiscovery {
                json!({"inventory_uri": format!("data://{}",Uuid::new_v4())})
            } else {
                json!({"inventory_uri": page["uri"]})
            };
            fixture::answer(fixture::EXECUTOR, step, &answer.to_string())
        } else {
            let id = context
                .split("collection_work")
                .skip(1)
                .find_map(|tail| {
                    let uri = tail.trim_start_matches([':', ' ']).strip_prefix("galaris://work/")?;
                    Uuid::parse_str(uri.get(..36)?).ok()
                })
                .expect("inventory request identifies the collection Work");
            let manifest = json!({"schema_version":"galaris.collection/v1","collection_work":format!("galaris://work/{id}"),
                "complete":true,"item_count":3,"items":[
                    {"key":"item-b","label":"First","inputs":{"name":"A & B"}},
                    {"key":"item-a","label":"Second","inputs":{"name":"C"}},
                    {"key":"item-c","label":"Third","inputs":{"name":"D"}}]});
            fixture::propose(
                fixture::EXECUTOR,
                step,
                "mcp__galaris__file_create",
                json!({"path":"data://","name":"Synthetic inventory","content":manifest.to_string()}),
            )
        }
    } else if !tools.is_empty() {
        assert_eq!(tools, ["team_list"]);
        if let Some(receipt) = receipt {
            assert_eq!(receipt["tool_use_id"], format!("toolu_{}", step - 1));
            assert!(fixture::prompt(&receipt["content"]).contains("items"));
            fixture::answer(fixture::EXECUTOR, step, "Synthetic directory results")
        } else {
            fixture::propose(
                fixture::EXECUTOR,
                step,
                "mcp__galaris__team_list",
                json!({}),
            )
        }
    } else {
        assert!(receipt.is_none());
        if context.contains("Reconcile synthetic reports.") {
            // The common system instructions describe the inventory_uri field.
            // The closing request must not receive the discovery receipt itself.
            assert!(!request["messages"].to_string().contains("inventory_uri"));
            assert!(!context.split("data://").skip(1).any(|tail| {
                tail.get(..36).is_some_and(|id| Uuid::parse_str(id).is_ok())
            }));
        }
        let content = if fixture::prompt(last).contains("Use the original synthetic method.") {
            "BLOCKED: Synthetic method unavailable."
        } else if matches!(scenario, Scenario::Retry | Scenario::Closing)
            && context.contains("<collection_item>")
            && context.contains("item-a")
            && context.contains("Number: 3")
            && !calls.iter().any(|call| {
                let text = call.to_string();
                text.contains("<collection_item>") && text.contains("item-a") && text.contains("Number: 3")
            })
        {
            // Exercise retry and early closure on a genuine provider interruption.
            calls.push(request);
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({"error":{"type":"invalid_request_error","message":"Synthetic input unavailable."}})),
            ).into_response();
        } else if scenario.closing() && context.contains("Reconcile synthetic reports.") {
            if scenario == Scenario::InvalidDiscovery {
                assert!(context.contains("Data inventory could not be verified"));
                assert!(!context.contains("Synthetic leaf result"));
            } else {
                assert!(context.contains("ERROR"));
                assert!(context.contains("Synthetic leaf result"));
            }
            "Synthetic early report"
        } else {
            if context.contains("Reconcile synthetic reports.") {
                assert!(context.matches("Synthetic leaf result").count() >= 3);
            }
            "Synthetic leaf result"
        };
        fixture::answer(fixture::EXECUTOR, step, content)
    };
    calls.push(request);
    response
}
