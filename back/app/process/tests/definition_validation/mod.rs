use super::*;

fn draft() -> Value {
    json!({
        "schema_version":"galaris.bpmn/v2",
        "variables":[{"name":"amount","type":"int","nullable":false}],
        "nodes":[{"id":"begin","kind":"start","title":"Start"},{"id":"finish","kind":"end","title":"End","outputs":["amount"]}],
        "flows":[{"id":"done","source":"begin","target":"finish"}]
    })
}

#[test]
fn missing_variable_warns_only_on_paths_that_bypass_an_assignment() {
    let mut graph = draft();
    graph["nodes"] = json!([
        {"id":"begin","kind":"start","title":"Start"},
        {"id":"choice","kind":"if","title":"Approval"},
        {"id":"yes","kind":"task","config":{"prompt":"Record amount"},"outputs":["amount"]},
        {"id":"no","kind":"event_none","title":"Declined"},
        {"id":"finish","kind":"end","outputs":["amount"]}
    ]);
    graph["flows"] = json!([
        {"id":"a","source":"begin","target":"choice"},
        {"id":"b","source":"choice","target":"yes","condition":"decision"},
        {"id":"c","source":"choice","target":"no"},
        {"id":"d","source":"yes","target":"finish"},
        {"id":"e","source":"no","target":"finish"}
    ]);
    let mut compiled = validation::validate(&json!({"graph":graph})).unwrap()["graph"].take();
    let warnings = diagnostics::missing(&compiled).unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0]["path"],
        json!(["Start", "Approval", "Declined", "finish"])
    );
    assert_eq!(warnings[0]["severity"], "warning");
    compiled["nodes"][0]["inputs"] = json!(["amount"]);
    assert!(diagnostics::missing(&compiled).unwrap().is_empty());
    compiled["nodes"][0]["inputs"] = json!([]);
    compiled["variables"][0]["default"] = json!({"type":"int","value":2});
    assert!(diagnostics::missing(&compiled).unwrap().is_empty());
}

#[cfg(galaris_server)]
pub(in crate::app::process) async fn verify(
    client: &reqwest::Client,
    api: &str,
    [owner, editor, denied]: [&str; 3],
    code: &str,
    xml: &str,
) {
    let url = format!("{api}/processes/internal/validate");
    let send = |token: &str, data: &Value| client.post(&url).bearer_auth(token).json(data).send();
    let body = json!({"xml":xml,"definition":{"code":code,"revision":1}});
    for token in [editor, denied] {
        assert_eq!(
            send(token, &body).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let mut stale = body.clone();
    stale["definition"]["revision"] = json!(2);
    assert_eq!(
        send(owner, &stale).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let ok = |data: &Value| {
        let response = send(owner, data);
        async move {
            response
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let packaged = xml.replace("<process ", r#"<import namespace="urn:book" location="book.bpmn" importType="http://www.omg.org/spec/BPMN/20100524/MODEL"/>
        <process id="another" isExecutable="true"><startEvent id="begin"/><endEvent id="stop"/>
            <sequenceFlow id="finish" sourceRef="begin" targetRef="stop"/>
        </process><process "#);
    let imports = json!({"book.bpmn":xml.replace("urn:detail","urn:book")});
    let chosen = ok(&json!({"xml":packaged,"process_ref":"example","imports":imports})).await;
    assert_eq!(chosen["graph"]["nodes"][0]["id"], "start");
    let other = ok(&json!({"xml":chosen["xml"],"process_ref":"another","imports":imports})).await;
    assert_eq!(other["graph"]["nodes"][0]["id"], "begin");
    let reopened = ok(&json!({"xml":other["xml"],"imports":imports})).await;
    assert_eq!(other, reopened);
    assert_eq!(
        send(owner, &json!({"xml":packaged,"imports":{}}))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let saved = ok(&body).await;
    assert_eq!(saved["valid"], true);
    assert_eq!(saved["xml"], xml);
    assert_eq!(saved["diagnostics"], json!([]));
    let graph = ok(&json!({"graph":draft(),"definition":body["definition"]})).await;
    assert_eq!(graph["diagnostics"][0]["code"], "variable_missing_on_path");
    assert_eq!(graph["diagnostics"][0]["node"], "finish");
    assert!(graph["xml"].as_str().unwrap().contains("urn:detail"));
    let round_trip = ok(&json!({"xml":graph["xml"]})).await;
    assert_eq!(round_trip, graph);
    for invalid in [
        json!({}),
        json!({"graph":draft(),"xml":xml}),
        json!({"xml":xml,"process_ref":"not_the_selected_process"}),
        json!({"xml":xml.replace("isExecutable=\"true\"","isExecutable=\"false\"")}),
        json!({"xml":xml.replace("<startEvent","<unknownElement/> <startEvent")}),
        json!({"xml":xml,"imports":{"extra.bpmn":false}}),
        json!({"xml":xml.replace("targetRef=\"end\"","targetRef=\"unknown\"")}),
    ] {
        let response = send(owner, &invalid).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let report = response.json::<Value>().await.unwrap();
        assert_eq!(report["valid"], false);
        assert_eq!(report["diagnostics"][0]["severity"], "error");
        assert_eq!(report["diagnostics"][0]["message"], report["detail"]);
    }
}
