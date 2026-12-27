use futures_util::stream;
use serde_json::{Value, json};
use uuid::Uuid;

use super::plan::{
    ArtifactPolicy, DeliveryPolicy, Plan, PlanError, PlanLimits, PlanResultRequirements, PlanScope,
    Recovery,
};
use super::*;
use crate::app::harness::{
    contracts::{
        Completion, DriverEvent, DriverStream, InferenceDriver, InferenceOrigin, InferenceRequest,
        ModelParameters,
    },
    inference::InferenceFacade,
};

fn internal() -> DriverPolicy {
    DriverPolicy::for_driver(None).unwrap()
}

fn inferred(selection: DispatchSelection) -> DispatchChoices {
    let DispatchSelection::Infer(choices) = selection else {
        panic!("expected multiple permitted choices")
    };
    choices
}

fn deterministic(
    selection: DispatchSelection,
) -> (DispatchDecision, DispatchReason, Option<Route>) {
    let DispatchSelection::Deterministic {
        decision,
        reason,
        work_route_directive,
    } = selection
    else {
        panic!("expected a deterministic decision")
    };
    (decision, reason, work_route_directive)
}

#[test]
fn driver_declarations_set_the_route_and_effort_matrix() {
    for (driver, expected) in [
        (
            "internal",
            vec![
                DispatchChoice::EXEC_STANDARD,
                DispatchChoice::EXEC_HIGH,
                DispatchChoice::PLAN_HIGH,
            ],
        ),
        (
            "claude_embedded",
            vec![
                DispatchChoice::EXEC_STANDARD,
                DispatchChoice::EXEC_HIGH,
                DispatchChoice::PLAN_HIGH,
            ],
        ),
        ("openai_messages", vec![DispatchChoice::EXEC_STANDARD]),
    ] {
        assert_eq!(
            DriverPolicy::for_driver(Some(driver)).unwrap().choices(),
            expected
        );
    }
    let non_galaris = DriverPolicy {
        use_planner: false,
        supports_high_effort: true,
        uses_llm_calls: false,
    };
    assert_eq!(non_galaris.choices(), [DispatchChoice::EXEC_STANDARD]);
    assert_eq!(
        DriverPolicy::for_driver(Some(" ")),
        Err(DispatchError::UnknownDriver)
    );
    assert_eq!(
        DriverPolicy::for_driver(Some("retired-runtime")),
        Err(DispatchError::UnknownDriver)
    );
}

#[test]
fn work_execution_projects_only_a_choice_permitted_by_its_dispatcher() {
    let selection = inferred(work_dispatch(internal(), WorkConstraints::default()).unwrap());
    let mut frozen = json!({
        "purpose":"agent.dispatch", "output":selection.output().unwrap(),
        "work_dispatch_choices":selection.choices(),
    });
    let plan = json!({"route":"PLAN","effort":"high","organization":"direct"});
    assert_eq!(
        work_model_route(&frozen, &plan),
        Some(json!({"route":"plan","effort":"high","source":"model"}))
    );
    for rejected in [DispatchChoice::END_STANDARD, DispatchChoice { route: Route::Plan, effort: Effort::Standard }] {
        assert!(work_model_route(&frozen, &json!(rejected)).is_none());
    }
    frozen["work_dispatch_choices"] = json!([DispatchChoice::EXEC_STANDARD]);
    assert!(work_model_route(&frozen, &plan).is_none());
    frozen["purpose"] = json!("agent.exec");
    assert!(work_model_route(&frozen, &json!(DispatchChoice::EXEC_STANDARD)).is_none());
}

#[test]
fn work_forcing_and_assigned_child_effort_are_resolved_without_a_model() {
    let (plan, reason, _) = deterministic(
        work_dispatch(
            internal(),
            WorkConstraints {
                forced_route: Some(" plan "),
                language: " FR ",
                current_message: "@exec @high",
                ..Default::default()
            },
        )
        .unwrap(),
    );
    assert_eq!(plan.choice, DispatchChoice::PLAN_HIGH);
    assert_eq!(plan.language, Language::Fr);
    assert_eq!(reason, DispatchReason::OnlyPermittedChoice);

    let (child, _, _) = deterministic(
        work_dispatch(
            internal(),
            WorkConstraints {
                child_effort: Some(Effort::High),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    assert_eq!(child.choice, DispatchChoice::EXEC_HIGH);

    for (driver, route, effort, child, expected) in [
        (
            "internal",
            Some("PLAN"),
            Some("standard"),
            None,
            DispatchError::IncompatibleConstraints,
        ),
        (
            "openai_messages",
            Some("PLAN"),
            None,
            None,
            DispatchError::IncompatibleConstraints,
        ),
        (
            "internal",
            Some("PLAN"),
            None,
            Some(Effort::High),
            DispatchError::IncompatibleConstraints,
        ),
        (
            "internal",
            Some("END"),
            None,
            None,
            DispatchError::InvalidForcedRoute,
        ),
        (
            "internal",
            None,
            Some("maximum"),
            None,
            DispatchError::InvalidForcedEffort,
        ),
    ] {
        let result = work_dispatch(
            DriverPolicy::for_driver(Some(driver)).unwrap(),
            WorkConstraints {
                forced_route: route,
                forced_effort: effort,
                child_effort: child,
                ..Default::default()
            },
        );
        assert_eq!(result.unwrap_err(), expected);
    }
}

#[test]
fn work_message_tags_are_bounded_by_human_authority_and_driver_capabilities() {
    for (message, sender_is_ai) in [
        ("@exec @plan @standard @high @approve", false),
        ("alice@plan.example, éclair@exec.example; @planned", false),
        ("Explain « @plan » and `@high` in this message", false),
        ("They wrote “@exec @standard” and '@plan'", false),
        ("A quote:\n> @exec @high\nPlease explain.", false),
        ("A code block:\n```\n@plan\n```", false),
        ("A code span: ``prefix ` @plan @high``", false),
        (
            "An example:\n~~~~text\n` @plan\n~~~\n@exec @standard\n~~~~",
            false,
        ),
        ("An example:\n```sh\n# ` @exec @high\n```", false),
        ("Do not execute \\@exec or \\@plan and \\@high.", false),
        ("@plan @high @approve", true),
    ] {
        let choices = inferred(
            work_dispatch(
                internal(),
                WorkConstraints {
                    current_message: message,
                    sender_is_ai,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        assert_eq!(choices.choices(), internal().choices());
    }
    let scoped = deterministic(
        work_dispatch(
            DriverPolicy::for_driver(Some("openai_messages")).unwrap(),
            WorkConstraints {
                current_message: "@plan @approve",
                ..Default::default()
            },
        )
        .unwrap(),
    );
    assert_eq!(scoped.0.choice, DispatchChoice::EXEC_STANDARD);
    let applied = deterministic(
        work_dispatch(
            internal(),
            WorkConstraints {
                current_message: "```\n@plan @high\n```\n(@exec), @standard. @approve",
                ..Default::default()
            },
        )
        .unwrap(),
    );
    assert_eq!(
        applied.0,
        DispatchDecision::direct(DispatchChoice::EXEC_STANDARD, Language::En)
    );
}

#[test]
fn peer_replies_stop_loops_but_allow_followups_and_new_turns() {
    let mut rows = vec![(Some(2), 1000); AI_BURST_MAX];
    assert_eq!(peer_stop(1, &rows), None);
    rows[1].0 = Some(1);
    assert_eq!(peer_stop(1, &rows), Some(DispatchReason::BurstCap));
    rows[3].0 = Some(1);
    assert_eq!(peer_stop(1, &rows), Some(DispatchReason::ExchangeDepthCap));
    rows[3].1 = 399;
    assert_eq!(peer_stop(1, &rows), None);
    rows[3] = (None, 1000);
    assert_eq!(peer_stop(1, &rows), None);
    for sender_is_ai in [false, true] {
        let (decision, _, _) = deterministic(conversation_dispatch(ConversationConstraints {
            sender_is_ai,
            peer_stop: Some(DispatchReason::ExchangeDepthCap),
            ..Default::default()
        }));
        assert_eq!(decision.choice.route, if sender_is_ai { Route::End } else { Route::Exec });
    }
}

#[test]
fn conversation_reply_gate_preserves_peer_policy_and_human_directness() {
    let options = |sender_is_ai, ai_gate_enabled, dispatcher_model_available| {
        ConversationConstraints {
            sender_is_ai,
            peer_stop: None,
            ai_gate_enabled,
            dispatcher_model_available,
            language: "fr",
            objective: "@plan Charge autorisée.",
        }
    };
    let (human, reason, work_directive) =
        deterministic(conversation_dispatch(options(false, true, true)));
    assert_eq!(human.choice, DispatchChoice::EXEC_STANDARD);
    assert_eq!(work_directive, Some(Route::Plan));
    assert_eq!(reason, DispatchReason::HumanSender);
    for (input, reason) in [
        (options(true, false, true), DispatchReason::GateDisabled),
        (options(true, false, false), DispatchReason::GateDisabled),
        (
            options(true, true, false),
            DispatchReason::NoDispatcherModel,
        ),
    ] {
        let (decision, actual, directive) = deterministic(conversation_dispatch(input));
        assert_eq!(decision.choice, DispatchChoice::EXEC_STANDARD);
        assert_eq!(actual, reason);
        assert!(directive.is_none());
    }
    let peer = inferred(conversation_dispatch(options(true, true, true)));
    assert_eq!(
        peer.choices(),
        [DispatchChoice::EXEC_STANDARD, DispatchChoice::END_STANDARD]
    );
    assert_eq!(peer.fallback().choice, DispatchChoice::END_STANDARD);
    for value in [
        json!({"route":"PLAN"}),
        json!({"route":"EXEC","effort":"high"}),
    ] {
        assert_eq!(
            peer.resolve_model_output(value),
            Err(DispatchError::InvalidModelOutput)
        );
    }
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

#[tokio::test]
async fn typed_routing_runs_through_the_model_neutral_facade() {
    let selection = inferred(work_dispatch(internal(), WorkConstraints::default()).unwrap());
    let request = InferenceRequest {
        run_id: Uuid::new_v4(),
        llm_id: 1,
        origin: InferenceOrigin::Standalone,
        prompt: "Choisis une route pour trois dossiers indépendants".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: selection.output().unwrap(),
        purpose: "agent_dispatch".into(),
        deadline_seconds: None,
    };
    let result = InferenceFacade::run(&ScriptedDecision, request).await;
    assert!(result.success);
    let route = selection
        .resolve_model_output(result.structured_output.unwrap())
        .unwrap();
    assert_eq!(route.choice, DispatchChoice::PLAN_HIGH);
    assert_eq!(route.language, Language::Fr);
}

fn leaf() -> Value {
    json!({"objective":"<p>Verify the synthetic record.</p>", "label":"Verify"})
}

fn catalog() -> std::collections::BTreeSet<String> {
    [
        "file_create",
        "file_read",
        "file_write",
        "messenger_room_send_file",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn plan(value: Value, limits: PlanLimits) -> Result<Plan, PlanError> {
    Plan::from_output(
        value,
        limits,
        &catalog(),
        "synthetic-v1",
        PlanResultRequirements::default(),
    )
}

fn limits(depth: usize, leaves: usize) -> PlanLimits {
    PlanLimits {
        max_depth: depth,
        max_leaves: leaves,
        parent_depth: 0,
    }
}

#[test]
fn plan_bounds_count_leaves_and_the_depth_needed_to_expand_collections() {
    let nested =
        json!({"objective":"<p>Complete the group.</p>","label":"Group","steps":[leaf(), leaf()]});
    assert!(plan(json!({"steps":[nested]}), limits(2, 2)).is_ok());
    assert_eq!(
        plan(json!({"steps":[nested]}), limits(1, 2)),
        Err(PlanError::ExcessDepth)
    );
    assert_eq!(
        plan(json!({"steps":[nested]}), limits(2, 1)),
        Err(PlanError::ExcessLeaves)
    );
    assert_eq!(
        plan(
            json!({"steps":[nested]}),
            PlanLimits {
                parent_depth: 1,
                ..limits(2, 2)
            }
        ),
        Err(PlanError::ExcessDepth)
    );

    let mut collection = leaf();
    collection["collection"] = json!({
        "inventory_objective":"<p>Resolve each record.</p>",
        "inventory_tools":["file_create","file_read"], "item_objective":"<p>Verify one record.</p>"
    });
    assert_eq!(
        plan(json!({"steps":[collection]}), limits(1, 1)),
        Err(PlanError::ExcessDepth)
    );
    assert!(plan(json!({"steps":[collection]}), limits(2, 1)).is_ok());
    collection["collection"]["inventory_tools"] = json!(["file_read"]);
    assert_eq!(
        plan(json!({"steps":[collection]}), limits(2, 1)),
        Err(PlanError::InvalidCollection)
    );
}

#[test]
fn plan_normalizes_artifacts_and_rejects_missing_exact_tools() {
    let mut production = leaf();
    production["tools"] = json!(["file_write"]);
    let mut delivery = leaf();
    delivery["tools"] = json!(["messenger_room_send_file"]);
    let requested = PlanResultRequirements {
        requires_file: true,
        requires_delivery: true,
        conversation_owns_delivery: false,
    };
    let value = json!({
        "brief":"{\"objective\":\"<p>Complete the synthetic handoff.</p>\"}",
        "tool_catalog_version":"ignored-model-value", "steps":[production, delivery],
    });
    let result = Plan::from_output(
        value,
        limits(2, 2),
        &catalog(),
        "version-from-catalog",
        requested,
    )
    .unwrap();
    assert_eq!(
        result.brief.unwrap().objective,
        "<p>Complete the synthetic handoff.</p>"
    );
    assert_eq!(result.tool_catalog_version, "version-from-catalog");
    assert_eq!(
        result.steps[0].artifact_policy,
        ArtifactPolicy::Intermediate
    );
    assert_eq!(result.steps[0].delivery_policy, DeliveryPolicy::Forbidden);
    assert_eq!(result.steps[1].artifact_policy, ArtifactPolicy::Final);
    assert_eq!(result.steps[1].delivery_policy, DeliveryPolicy::Required);

    assert_eq!(
        Plan::from_output(
            json!({"steps":[delivery]}),
            limits(2, 2),
            &catalog(),
            "",
            requested
        ),
        Err(PlanError::FileProductionRequired)
    );
    assert_eq!(
        Plan::from_output(
            json!({"steps":[production]}),
            limits(2, 2),
            &catalog(),
            "",
            requested
        ),
        Err(PlanError::FileDeliveryRequired)
    );
    production["artifact_policy"] = json!("final");
    assert_eq!(
        plan(json!({"steps":[production]}), limits(2, 2))
            .unwrap()
            .steps[0]
            .artifact_policy,
        ArtifactPolicy::Final
    );
    production["tools"] = json!(["File_Write"]);
    assert_eq!(
        plan(json!({"steps":[production]}), limits(2, 2)),
        Err(PlanError::UnmountedTool)
    );
}

#[test]
fn plan_work_and_recovery_cannot_expand_past_their_admitted_shape() {
    for count in [json!(5), json!(6), json!(1001), Value::Null] {
        let mut batch = leaf();
        batch["item_count"] = count;
        assert!(plan(json!({"steps":[batch]}), limits(2, 3)).is_ok());
        batch["item_work"] = json!("mechanical");
        assert!(plan(json!({"steps":[batch]}), limits(2, 3)).is_ok());
    }
    let mut closing = leaf();
    closing["run_after_failure"] = json!(true);
    assert_eq!(
        plan(json!({"steps":[closing, leaf()]}), limits(2, 3)),
        Err(PlanError::NonTrailingClosingAction)
    );
    assert!(plan(json!({"steps":[leaf(), closing]}), limits(2, 3)).is_ok());
    closing["steps"] = json!([leaf()]);
    assert_eq!(
        plan(json!({"steps":[closing]}), limits(2, 3)),
        Err(PlanError::ClosingActionHasChildren)
    );

    for (outcome, steps) in [("REPLAN", json!([])), ("FAIL", json!([leaf()]))] {
        assert_eq!(
            Recovery::from_output(
                json!({"outcome":outcome,"steps":steps}),
                limits(2, 2),
                &catalog()
            ),
            Err(PlanError::RecoveryShape)
        );
    }
    assert!(
        Recovery::from_output(
            json!({"outcome":"REPLAN","steps":[leaf()]}),
            limits(2, 2),
            &catalog()
        )
        .is_ok()
    );
}

#[test]
fn plan_scope_checks_group_requirements_and_exact_target_references() {
    let requirements = ["first".into(), "second".into()].into();
    let targets = ["document://synthetic-inventory".into()].into();
    let scope = PlanScope {
        known_requirements: &requirements,
        granted_targets: &targets,
    };
    let mut first = leaf();
    first["requirement_ids"] = json!(["first"]);
    first["target_refs"] = json!(["document://synthetic-inventory"]);
    let mut second = leaf();
    second["requirement_ids"] = json!(["second"]);
    let mut group = leaf();
    group["requirement_ids"] = json!(["first", "second"]);
    group["steps"] = json!([first, second]);
    let checked = plan(json!({"steps":[group]}), limits(2, 2)).unwrap();
    assert!(scope.validate(&checked.steps, None).is_ok());

    group["requirement_ids"] = json!(["first"]);
    let outside_group = plan(json!({"steps":[group]}), limits(2, 2)).unwrap();
    assert_eq!(
        scope.validate(&outside_group.steps, None),
        Err(PlanError::UnknownRequirement)
    );

    first["target_refs"] = json!(["document://synthetic-inventory-other"]);
    let guessed = plan(json!({"steps":[first, second]}), limits(2, 2)).unwrap();
    assert_eq!(
        scope.validate(&guessed.steps, None),
        Err(PlanError::UnadmittedTarget)
    );

    let omitted = plan(json!({"steps":[second]}), limits(2, 2)).unwrap();
    assert_eq!(
        scope.validate(&omitted.steps, None),
        Err(PlanError::OmittedRequirement)
    );
    assert!(
        scope
            .validate(&omitted.steps, Some(&["second".into()].into()))
            .is_ok()
    );
}
#[test]
fn inventory_binds_the_work_and_preserves_input_order_without_duplicate_allocations() {
    use super::plan::collection::{Inventory, inventory_uri};
    let root = Uuid::new_v4();
    let data = json!({"schema_version":"galaris.collection/v1","collection_work":format!("galaris://work/{root}"),
        "complete":true,"item_count":2,"items":[
            {"key":"z","label":"First","inputs":{"uri":"document://synthetic?x=1&y=2"}},
            {"key":"a","label":"Second","inputs":{}}]});
    let inventory = Inventory::parse(&data.to_string(), root).unwrap();
    let first = inventory.wave(0, 1).unwrap();
    assert_eq!(first[0].key, "z");
    assert_eq!(inventory.wave(first.len(), 5).unwrap()[0].key, "a");
    assert!(inventory.wave(2, 2).unwrap().is_empty());
    assert!(inventory.wave(3, 2).is_none());
    assert!(Inventory::parse(&data.to_string(), Uuid::new_v4()).is_none());
    for (path, wrong) in [
        ("/item_count", json!(3)),
        ("/complete", json!(false)),
        ("/items/1/key", json!("z")),
        ("/items/0/inputs/uri", json!(1)),
    ] {
        let mut bad = data.clone();
        *bad.pointer_mut(path).unwrap() = wrong;
        assert!(Inventory::parse(&bad.to_string(), root).is_none(), "{path}");
    }
    let mut large = data.clone();
    large["items"] = json!(
        (0..1001)
            .map(|i| json!({
                "key":format!("{}-{i}", "k".repeat(501)),
                "label": "l".repeat(401),
                "inputs":{"text":"t".repeat(1100)}
            }))
            .collect::<Vec<_>>()
    );
    large["items"][1000]["inputs"]["text"] = json!("t".repeat(4001));
    for n in 0..33 {
        large["items"][1000]["inputs"][format!("extra{n}")] = json!("additional");
    }
    large["item_count"] = json!(1001);
    let text = large.to_string();
    assert!(text.len() > 2_000_000);
    let full = Inventory::parse(&text, root).unwrap();
    assert_eq!(
        full.wave(1000, 3).unwrap()[0].key,
        format!("{}-1000", "k".repeat(501))
    );
    assert_eq!(json!(full), large);
    let mut bad = data;
    bad["items"][0]["tools"] = json!(["file_create"]);
    assert!(Inventory::parse(&bad.to_string(), root).is_none());
    assert_eq!(
        inventory_uri(&json!({"inventory_uri":format!("document://{root}")}).to_string()),
        Some(format!("data://{root}"))
    );
    assert!(
        inventory_uri(&json!({"inventory_uri":format!("data://{root}?revision=2")}).to_string())
            .is_none()
    );
    let body = json!({"inventory_uri":format!("data://{root}")});
    assert_eq!(
        inventory_uri(&format!("```json\n{body}\n```")),
        Some(format!("data://{root}"))
    );
    assert!(inventory_uri(&format!("```json\n{body}\n```\n{body}")).is_none());
}
