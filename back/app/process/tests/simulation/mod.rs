use super::*;

#[cfg(galaris_server)]
pub(in crate::app::process) mod http;

fn approval(threshold: i32) -> Value {
    json!({
        "schema_version":"galaris.bpmn/v2",
        "variables":[{"name":"amount","type":"int","nullable":false}],
        "nodes":[
            {"id":"begin","kind":"start","inputs":["amount"]},
            {"id":"approve","kind":"if","config":{"mode":"code","code":"return True"}},
            {"id":"accepted","kind":"task","config":{"prompt":"Record a synthetic amount"},"outputs":["amount"]},
            {"id":"declined","kind":"event_none"},
            {"id":"done","kind":"end","outputs":["amount"]}],
        "flows":[
            {"id":"a","source":"begin","target":"approve"},
            {"id":"b","source":"approve","target":"accepted","condition":format!("decision and data.amount.value >= {threshold}")},
            {"id":"c","source":"approve","target":"declined"},
            {"id":"d","source":"accepted","target":"done"},
            {"id":"e","source":"declined","target":"done"}]
    })
}

#[tokio::test]
async fn simulation_compares_first_branch_with_evidence_and_requests_missing_fixture() {
    let saved = profile::prepare(&mut json!({"graph":approval(100)}))
        .await
        .unwrap();
    let draft = profile::prepare(&mut json!({"graph":approval(150)}))
        .await
        .unwrap();
    let mut case = json!({"input":{"amount":120},"start_event_id":"begin",
        "responses":{"approve":{"decision":true},"accepted":{"amount":120}}});
    let result = comparison("example", &Definitions::new(), &draft, Some(&saved), &case);
    assert_eq!(result["draft"]["status"], "success", "{result}");
    assert_eq!(result["saved"]["output"], result["draft"]["output"]);
    assert_eq!(result["difference"]["kind"], "path");
    assert_eq!(result["difference"]["saved"]["route"]["target"], "accepted");
    assert_eq!(
        result["difference"]["draft"]["route"],
        json!({
            "target":"declined","title":"declined","tests":[{"condition":"decision and data.amount.value >= 150",
            "matched":false,"values":{"decision":true,"data.amount":{"type":"int","value":120}}}]
        })
    );
    case["responses"] = json!({});
    let missing = comparison("example", &Definitions::new(), &draft, None, &case);
    assert_eq!(missing["draft"]["request"]["node"], "approve");
    assert_eq!(
        missing["draft"]["request"]["variables"][0]["name"],
        "decision"
    );
    assert_eq!(missing["saved"], Value::Null);
    assert!(missing["draft"]["steps"][0].get("route").is_none());
}

#[tokio::test]
async fn simulation_injects_only_eligible_events_and_never_invokes_an_activity() {
    let mut graph = json!({"schema_version":"galaris.bpmn/v2",
        "nodes":[{"id":"s","kind":"start"},{"id":"activity","kind":"rest","config":{"service_code":"fixture"}},
            {"id":"denied","kind":"error_boundary","config":{"error_code":"rest_http_error"}},
            {"id":"complete","kind":"end"},{"id":"failed","kind":"end"}],
        "flows":[{"id":"begin","source":"s","target":"activity"},
            {"id":"ok","source":"activity","target":"complete"},
            {"id":"caught","source":"activity","target":"denied"},
            {"id":"finish","source":"denied","target":"failed"}]});
    let rest = profile::prepare(&mut json!({"graph":graph})).await.unwrap();
    let run = |graph: &Value, case: Value| {
        comparison("service", &Definitions::new(), graph, None, &case)["draft"].clone()
    };
    let denied = run(
        &rest,
        json!({"events":{"activity":{"kind":"rest_denied"}},"expected":{}}),
    );
    assert_eq!(denied["exact_check"], true, "{denied}");
    assert_eq!(denied["steps"][3]["node"], "failed");
    let refused = run(
        &rest,
        json!({"events":{"activity":{"kind":"service_refused"}},"expected_error":"node_failed"}),
    );
    assert_eq!(refused["exact_check"], true);
    let late = run(&rest, json!({"events":{"denied":{"kind":"rest_denied"}}}));
    assert_eq!(late["status"], "error");
    graph["nodes"][1] =
        json!({"id":"activity","kind":"human_task","config":{"prompt":"Approve this sample"}});
    graph["nodes"][2] = json!({"id":"denied","kind":"timer_boundary","title":"Deadline"});
    let human = profile::prepare(&mut json!({"graph":graph})).await.unwrap();
    let expired = run(
        &human,
        json!({"events":{"activity":{"kind":"human_timeout","boundary_id":"denied"}}}),
    );
    assert_eq!(expired["steps"][3]["node"], "failed");
    let unavailable = run(
        &human,
        json!({"events":{"activity":{"kind":"service_refused"}}}),
    );
    assert_eq!(unavailable["status"], "error");
    assert!(unavailable.get("error_code").is_none());
}

#[test]
fn simulation_calls_only_current_registered_children_and_propagates_selected_outputs() {
    let field = json!({"name":"result","type":"string","nullable":false});
    let child = json!({"schema_version":"galaris.bpmn/v2","variables":[field],
        "nodes":[{"kind":"start","id":"start","inputs":["result"]},{"kind":"end","id":"done","outputs":["result"]}],
        "flows":[{"source":"start","target":"done"}]});
    let parent = json!({"schema_version":"galaris.bpmn/v2","variables":[field],
        "nodes":[{"kind":"start","id":"s"},{"id":"invoke","kind":"call","outputs":["result"],
          "config":{"direct_call":true,"process_code":"child"}},{"kind":"end","id":"e","outputs":["result"]}],
        "flows":[{"source":"s","target":"invoke"},{"source":"invoke","target":"e"}]});
    let mut models = HashMap::from([("root".to_string(), parent)]);
    let mut case = json!({"simulation_context":{},"input":{}});
    assert_eq!(simulate("root", &models, &case)["status"], "error");
    models.insert("child".into(), child);
    assert_eq!(
        simulate("root", &models, &case)["request"]["variables"][0]["name"],
        "result"
    );
    case["responses"] = json!({"invoke":{"result":"sample"}});
    let outcome = simulate("root", &models, &case);
    assert_eq!(outcome["output"]["result"]["value"], "sample", "{outcome}");
    assert_eq!(outcome["steps"][2]["node"], "invoke/start");
    case["simulation_context"]["events"] = json!({"invoke":{"kind":"missing_output"}});
    assert_eq!(
        simulate("root", &models, &case)["error_code"],
        "missing_called_output"
    );
}

#[tokio::test]
async fn simulation_replays_declared_xml_entry_without_recompiling_for_execution() {
    let graph = json!({"schema_version":"galaris.bpmn/v2",
        "variables":[{"name":"amount","type":"int","nullable":false}],
        "nodes":[{"id":"s","kind":"start","inputs":["amount"]},{"id":"e","kind":"end","outputs":["amount"]}],
        "flows":[{"id":"a","source":"s","target":"e"}]});
    let xml = validation::authoring::prepare("invoice", &json!({"graph":graph})).unwrap();
    let mut body = json!({"xml":xml,"process_ref":"invoice","input":{"amount":55}});
    let imported = xml.replace("<process ", r#"<import namespace="urn:book" location="book.bpmn" importType="http://www.omg.org/spec/BPMN/20100524/MODEL"/><process "#);
    let mut bundled = json!({"xml":imported,"process_ref":"invoice","input":{"amount":55},
        "imports":{"book.bpmn":r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:book"/>"#}});
    let parsed = profile::prepare(&mut body).await.unwrap();
    assert_eq!(profile::prepare(&mut bundled).await.unwrap(), parsed);
    let result = comparison("invoice", &Definitions::new(), &parsed, None, &body);
    assert_eq!(
        result["draft"]["output"]["amount"],
        json!({"type":"int","value":55}),
        "{result}"
    );
    assert!(
        profile::prepare(&mut json!({"xml":xml,"process_ref":"absent"}))
            .await
            .is_err()
    );
}

#[test]
fn repeated_fixture_data_stops_only_on_a_repeated_state() {
    let graph = json!({"schema_version":"galaris.bpmn/v2",
        "variables":[{"name":"sample","type":"string","nullable":false}],
        "nodes":[{"kind":"start","id":"s"},{"kind":"task","id":"repeat","outputs":["sample"]},
            {"kind":"if","id":"branch"},{"kind":"end","id":"done"}],
        "flows":[{"source":"s","target":"repeat"},{"source":"repeat","target":"branch"},
            {"source":"branch","target":"repeat","condition":"true"},{"source":"branch","target":"done"}]});
    let models = HashMap::from([("root".to_string(), graph)]);
    let case =
        json!({"simulation_context":{},"responses":{"repeat":{"sample":"z".repeat(128*1024)}}});
    let result = simulate("root", &models, &case);
    assert_eq!(result["status"], "error");
    assert!(
        result["error"]
            .as_str()
            .unwrap()
            .contains("repeats the same state")
    );
}

#[test]
fn long_finite_simulations_keep_their_output() {
    let mut nodes = vec![json!({"kind":"start","id":"start"})];
    let mut flows = vec![];
    let mut previous = "start".to_owned();
    for i in 0..600 {
        let next = format!("node{i}");
        nodes.push(json!({"kind":"event_none","id":next}));
        flows.push(json!({"source":previous,"target":next}));
        previous = next;
    }
    nodes.push(json!({"kind":"end","id":"end"}));
    flows.push(json!({"source":previous,"target":"end"}));
    let graph =
        json!({"schema_version":"galaris.bpmn/v2","nodes":nodes,"flows":flows,"variables":[]});
    let models = HashMap::from([("root".to_owned(), graph)]);
    let result = simulate("root", &models, &json!({"simulation_context":{}}));
    assert_eq!(result["status"], "success", "{}", result["error"]);
    assert_eq!(result["steps"].as_array().unwrap().len(), 602);
}
