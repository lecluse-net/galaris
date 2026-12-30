use super::*;

pub(super) async fn exercise(
    client: &reqwest::Client,
    api: &str,
    model: &str,
    profile: &str,
    owner: &str,
    denied: &str,
) {
    let origin = api.strip_suffix("/llm/openai").unwrap();
    let direct = format!("{origin}/llm/anthropic/v1");
    let profiles = format!("{origin}/profile/anthropic/v1");
    let post_call =
        |endpoint: &str, input: Value| client.post(format!("{endpoint}/messages")).json(&input);
    let input =
        json!({"model":model,"max_tokens":64,"messages":[{"role":"user","content":"Test"}]});
    let anonymous = post_call(&direct, input.clone()).send().await.unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        anonymous.json::<Value>().await.unwrap()["error"]["type"],
        "authentication_error"
    );
    let rejected = post_call(&profiles, input.clone())
        .header("x-api-key", denied)
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        rejected.json::<Value>().await.unwrap()["error"]["type"],
        "permission_error"
    );
    let forged = post_call(&direct, input.clone())
        .bearer_auth(owner)
        .header("x-galaris-work-id", Uuid::new_v4().to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);
    for (url, selector) in [(&direct, model), (&profiles, profile)] {
        let response = client
            .get(format!("{url}/models"))
            .header("x-api-key", owner)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let models: Value = response.json().await.unwrap();
        assert!(
            models["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["id"] == selector)
        );
        let mut body = input.clone();
        body["model"] = json!(selector);
        let count = client
            .post(format!("{url}/messages/count_tokens"))
            .bearer_auth(owner)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(count.status(), StatusCode::OK);
        assert_eq!(
            count.json::<Value>().await.unwrap(),
            json!({"input_tokens":8})
        );
        let stream = selector == profile;
        body["stream"] = json!(stream);
        let response = post_call(url, body)
            .header("x-api-key", owner)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().contains_key("x-galaris-llm-call-id"));
        let usage = json!({"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":5});
        if stream {
            let reply = response.text().await.unwrap();
            let frames: Vec<Value> = reply
                .lines()
                .filter_map(|line| serde_json::from_str(line.strip_prefix("data: ")?).ok())
                .collect();
            assert_eq!(frames[0]["type"], "message_start");
            assert_eq!(frames[0]["message"]["usage"]["input_tokens"], 8);
            assert_eq!(frames.last().unwrap()["type"], "message_stop");
            assert_eq!(frames[frames.len() - 2]["usage"], usage);
            assert_eq!(
                frames[frames.len() - 2]["delta"]["stop_reason"],
                "max_tokens"
            );
            assert_eq!(
                frames
                    .iter()
                    .filter_map(|frame| frame["delta"]["text"].as_str())
                    .collect::<String>(),
                "Bonjour à tous"
            );
        } else {
            let reply: Value = response.json().await.unwrap();
            assert_eq!(
                reply["content"][0],
                json!({"type":"text","text":"Bonjour à tous"})
            );
            assert_eq!(reply["model"], model);
            assert_eq!(reply["stop_reason"], "max_tokens");
            assert_eq!(reply["usage"], usage);
        }
    }
    let mut tool = input;
    tool["messages"][0]["content"] = json!([{"type":"text","text":"client-function"}]);
    tool["tools"] = json!([{"name":"team_list","input_schema":{"type":"object","properties":{}}}]);
    tool["tool_choice"] =
        json!({"type":"tool","name":"team_list","disable_parallel_tool_use":true});
    tool["stop_sequences"] = json!(["Synthetic stop"]);
    let response = post_call(&direct, tool)
        .bearer_auth(owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let reply: Value = response.json().await.unwrap();
    assert_eq!(reply["stop_reason"], "tool_use");
    assert_eq!(
        reply["content"][0],
        json!({"type":"tool_use","id":"client-call","name":"team_list","input":{}})
    );
    let history = json!({"model":model,"max_tokens":64,"messages":[
        {"role":"user","content":"client-function"},
        {"role":"assistant","content":reply["content"]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"client-call",
            "is_error":true,"content":[{"type":"text","text":"Directory unavailable"}]}]}
    ]});
    let response = post_call(&direct, history)
        .bearer_auth(owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}
