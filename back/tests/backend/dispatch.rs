use crate::app::dispatch::{
    DispatchChoice, DispatchChoices, DispatchSelection, Effort, Language, Route,
    RoutingCapabilities, WorkConstraints, work_dispatch,
};
use futures_util::stream;
use serde_json::{Value, json};
use uuid::Uuid;
use crate::app::inference::{
    contracts::{
        Output, Completion, DriverEvent, DriverStream, InferenceDriver, InferenceOrigin, InferenceRequest,
        ModelParameters,
    },
    facade::InferenceFacade,
};

/// Project the validated choice of the existing dispatcher inference. The
/// Work owner still verifies its lease, model targets and handoff separately.
pub(crate) fn work_model_route(frozen: &Value, output: &Value) -> Option<Value> {
    if frozen["purpose"] != "agent.dispatch" {
        return None;
    }
    let choices: Vec<DispatchChoice> =
        serde_json::from_value(frozen["work_dispatch_choices"].clone()).ok()?;
    let selected = match frozen["output"]["kind"].as_str()? {
        "decision" => {
            let questions = serde_json::from_value(frozen["output"]["questions"].clone()).ok()?;
            let result: crate::app::inference::decision::DecisionResult =
                serde_json::from_value(output.clone()).ok()?;
            result.validate(&questions).ok()?;
            let code = result.answers.get("dispatch")?.choice.as_str();
            *choices.iter().find(|choice| choice.work_code() == Some(code))?
        }
        "registered" if frozen["output"]["spec"]["contract"] == "galaris.dispatcher.active/v5" => {
            serde_json::from_value(output.clone()).ok()?
        }
        _ => return None,
    };
    if !choices.contains(&selected) {
        return None;
    }
    selected.work_projection(true)
}

fn dispatch_selection() -> DispatchChoices {
    let driver = RoutingCapabilities {
        use_planner: true,
        supports_high_effort: true,
        uses_llm_calls: true,
    };
    let DispatchSelection::Infer(choices) = work_dispatch(driver, WorkConstraints::default()).unwrap() else {
        panic!("expected multiple permitted choices")
    };
    choices
}

pub(crate) fn work_execution_projects_only_a_choice_permitted_by_its_dispatcher() {
    let selection = dispatch_selection();
    let mut frozen = json!({
        "purpose":"agent.dispatch", "output":crate::app::orchestration::dispatch_output::output(&selection).unwrap(),
        "work_dispatch_choices":selection.choices(),
    });
    let plan = json!({"route":"PLAN","effort":"high","organization":"direct"});
    assert_eq!(
        work_model_route(&frozen, &plan),
        Some(json!({"route":"plan","effort":"high","source":"model"}))
    );
    for rejected in [
        DispatchChoice { route: Route::End, effort: Effort::Standard },
        DispatchChoice { route: Route::Plan, effort: Effort::Standard },
    ] {
        assert!(work_model_route(&frozen, &json!(rejected)).is_none());
    }
    let standard = DispatchChoice { route: Route::Exec, effort: Effort::Standard };
    frozen["work_dispatch_choices"] = json!([standard]);
    assert!(work_model_route(&frozen, &plan).is_none());
    frozen["purpose"] = json!("agent.exec");
    assert!(work_model_route(&frozen, &json!(standard)).is_none());
}

struct ScriptedDecision;

impl InferenceDriver for ScriptedDecision {
    fn stream(&self, request: InferenceRequest) -> DriverStream {
        assert!(matches!(request.output, Output::ToolJson { .. }));
        Box::pin(stream::iter([Ok(DriverEvent::Completed(Completion {
            structured_output: Some(json!({"route":"PLAN","effort":"standard","language":"fr"})),
            finish_reason: Some("tool_calls".to_owned()),
            ..Default::default()
        }))]))
    }
}

pub(crate) async fn typed_routing_runs_through_the_model_neutral_facade() {
    let selection = dispatch_selection();
    let request = InferenceRequest {
        run_id: Uuid::new_v4(),
        llm_id: 1,
        origin: InferenceOrigin::Standalone,
        prompt: "Choisis une route pour trois dossiers indépendants".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: crate::app::orchestration::dispatch_output::output(&selection).unwrap(),
        purpose: "agent_dispatch".into(),
        deadline_seconds: None,
    };
    let result = InferenceFacade::run(&ScriptedDecision, request).await;
    assert!(result.success);
    let route = selection
        .resolve_model_output(result.structured_output.unwrap())
        .unwrap();
    assert_eq!(route.choice, DispatchChoice { route: Route::Plan, effort: Effort::High });
    assert_eq!(route.language, Language::Fr);
}
