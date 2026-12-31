use futures_util::StreamExt;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::app::inference::{
    contracts::{
        AgentEvent, Completion, DriverEvent, DriverStream, InferenceDriver, InferenceOrigin,
        ModelParameters, Usage,
    },
    facade::{InferenceFacade, PhysicalAgentEvent},
};

fn spec(contract: &str, mode: StructuredMode) -> StructuredOutputSpec {
    StructuredOutputSpec::specification(contract, mode, Map::new()).unwrap()
}

fn contract(contract: &str) -> ResolvedOutput {
    spec(contract, StructuredMode::Tool).resolve().unwrap()
}

#[test]
fn document_summary_preserves_the_description_and_rejects_invalid_shapes() {
    let summary = contract(DOCUMENT_SUMMARY);
    let description = "é".repeat(1201);
    assert_eq!(
        summary
            .validate(json!({"description": description, "unrequested": "ignored"}))
            .unwrap(),
        json!({"description": description})
    );
    for candidate in [
        json!({}),
        json!({"description": ""}),
        json!({"description": 17}),
    ] {
        assert_eq!(summary.validate(candidate), Err(SHAPE_ERROR));
    }
}

#[test]
fn current_contracts_accept_whole_results_and_keep_persisted_versions_intact() {
    for (name, output) in [
        (
            "document.generated-summary",
            json!({"description": "ü".repeat(1201)}),
        ),
        (
            "conversation.process-inputs",
            json!({
                "action":"collect","launch_requested":true,
                "question":"ą".repeat(6001),"searches":vec!["search"; 21]
            }),
        ),
        (
            "contact.owner",
            json!({"status":"identified","evidence_quotes":vec!["quote"; 7]}),
        ),
        (
            "memory.summary",
            json!({"facts":vec![json!({
            "predicate":"p".repeat(81),"value":true
        });13]}),
        ),
    ] {
        let v1 = format!("galaris.{name}/v1");
        let v2 = format!("galaris.{name}/v2");
        assert_eq!(
            contract(&v1).validate(output.clone()),
            Err(SHAPE_ERROR),
            "{name}"
        );
        let result = contract(&v2).validate(output.clone()).unwrap();
        for (field, value) in output.as_object().unwrap() {
            assert_eq!(result[field], *value, "{name} {field}");
        }
        let mut frozen = spec(&v1, StructuredMode::Prompted);
        frozen.json_schema = spec(&v2, StructuredMode::Prompted).json_schema;
        assert!(frozen.resolve().is_err(), "{name}");
    }
    assert!(
        contract("galaris.contact.owner/v2")
            .validate(json!({
                "status":"identified","display_name":"a".repeat(501)
            }))
            .is_ok()
    );
}

#[test]
fn current_and_frozen_dispatcher_contracts_normalize_defaults() {
    for (name, value, expected) in [
        (
            "galaris.dispatcher.active/v1",
            json!({"route":"PLAN","requires_action":"yes","reasoning":"ignored","language":" FR "}),
            json!({"route":"PLAN","effort":"standard","requires_action":true,"language":"fr"}),
        ),
        (
            "galaris.dispatcher.active/v2",
            json!({"route":"EXEC","language":null}),
            json!({"route":"EXEC","effort":"standard","language":"en"}),
        ),
        (
            "galaris.dispatcher.active/v4",
            json!({"route":"PLAN","organization":"tracked"}),
            json!({"route":"PLAN","effort":"standard","language":"en"}),
        ),
        (
            "galaris.dispatcher.active/v5",
            json!({"route":"EXEC","language":2}),
            json!({
                "route":"EXEC","effort":"standard","language":"en",
                "organization":"direct","clarification_questions":[],
            }),
        ),
        (
            "galaris.dispatcher.active/v5",
            json!({"route":" eXeC ","effort":" Standard ","organization":" CLARIFY ","clarification_questions":" Which section? "}),
            json!({"route":"EXEC","effort":"standard","language":"en","organization":"clarify","clarification_questions":["Which section?"]}),
        ),
        (
            "galaris.dispatcher.conversation/v1",
            json!({"route":"END","language":"zh","unexpected":7}),
            json!({"route":"END","effort":"standard","language":"zh","requires_action":false}),
        ),
        (
            "galaris.dispatcher.conversation/v2",
            json!({"route":"EXEC","language":"fr-FR","requires_action":true}),
            json!({"route":"EXEC","effort":"standard","language":"en"}),
        ),
    ] {
        assert_eq!(contract(name).validate(value).unwrap(), expected, "{name}");
    }

    for (organization, questions) in [("clarify", json!([1])), ("direct", json!("Which section?"))]
    {
        let value =
            json!({"route":"EXEC","organization":organization,"clarification_questions":questions});
        let normalized = contract("galaris.dispatcher.active/v5")
            .validate(value)
            .unwrap();
        assert_eq!(normalized["organization"], organization);
        assert_eq!(normalized["clarification_questions"], json!([]));
    }
    for value in [
        json!({"route":"EXEC or PLAN"}),
        json!({"route":"EXEC","effort":"extra high"}),
        json!({"route":"EXEC","organization":"direct or clarify"}),
    ] {
        assert_eq!(
            contract("galaris.dispatcher.active/v5").validate(value),
            Err(SHAPE_ERROR)
        );
    }

    for value in [
        json!({"route":"PLAN"}),
        json!({"route":"EXEC","effort":"high"}),
    ] {
        assert_eq!(
            contract("galaris.dispatcher.conversation/v2").validate(value),
            Err(SHAPE_ERROR)
        );
    }
}

#[test]
fn process_answers_preserve_open_json_and_enforce_strict_binary_output() {
    let work = contract("galaris.process.work-answer/v1");
    let output = json!({"output":{"a":[null,false,{"français":true}],"b":42}});
    assert_eq!(work.validate(output.clone()).unwrap(), output);
    for invalid in [
        json!({"output": []}),
        json!({"output": {}, "unexpected": 0}),
    ] {
        assert_eq!(work.validate(invalid), Err(SHAPE_ERROR));
    }
    let binary = contract("galaris.process.binary-answer/v1");
    assert_eq!(
        binary.validate(json!({"decision":false})).unwrap(),
        json!({"decision":false})
    );
    for invalid in [
        json!({"decision":"true"}),
        json!({"decision":1}),
        json!({"decision":true,"wrong":0}),
    ] {
        assert_eq!(binary.validate(invalid), Err(SHAPE_ERROR));
    }
}

#[test]
fn preparation_defaults_match_pydantic_and_leave_nested_data_opaque() {
    let assessments = contract("galaris.conversation.process-inputs/v1");
    assert_eq!(
        assessments
            .validate(json!({"action":"collect","launch_requested":"ON"}))
            .unwrap(),
        json!({
            "action":"collect","launch_requested":true,"single_launch":false,"values":{},
            "question":"","searches":[],"null_evidence":{},
        })
    );
    assert_eq!(
        assessments.validate(json!({
            "action":"collect","launch_requested":true,"single_launch":"true",
        })),
        Err(SHAPE_ERROR)
    );

    let proposals = contract("galaris.conversation.process-launch-plan/v1");
    assert_eq!(
        proposals
            .validate(json!({"launches":[
                {"workflow_id":"fixture","typed_values":"on","start_event_id":null},
                {"workflow_id":"second","input":{"typed_values":"on"},"start_event_id":"entry"},
            ]}))
            .unwrap(),
        json!({"launches":[
            {"workflow_id":"fixture","typed_values":true,"input":{}},
            {"workflow_id":"second","typed_values":false,"input":{"typed_values":"on"},"start_event_id":"entry"},
        ]})
    );
    for payload in [
        json!({"launches":[{"workflow_id":""}]}),
        json!({"launches":[{"workflow_id":"fixture","start_event_id":""}]}),
        json!({"launches":[{"workflow_id":"fixture","extra":0}]}),
    ] {
        assert_eq!(proposals.validate(payload), Err(SHAPE_ERROR));
    }

    assert_eq!(
        contract("galaris.contact.owner/v1")
            .validate(json!({"status":"unresolved"}))
            .unwrap(),
        json!({"status":"unresolved","display_name":"","evidence_quotes":[],"messaging_platform":null})
    );
}

#[test]
fn decisions_only_select_exactly_one_available_option_per_question() {
    let context = json!({
        "mail": {"instructions":"Choose the delivery result.","criteria":{"skip":"None","send":"Send"}},
        "notification": {"type":"choice","instructions":"Choose a channel.","criteria":{"room":"Room"}},
    });
    let mut request = spec(DECISION, StructuredMode::Tool);
    request.context = context.as_object().unwrap().clone();
    let resolved = request.resolve().unwrap();
    let allowed = json!({"selections":{"mail":"send","notification":"room"}});
    assert_eq!(resolved.validate(allowed.clone()).unwrap(), allowed);
    for rejected in [
        json!({"selections":{"mail":"missing","notification":"room"}}),
        json!({"selections":{"mail":"send"}}),
        json!({"selections":{"mail":"send","notification":"room","unknown":"room"}}),
        json!({"selections":{"mail":true,"notification":"room"}}),
    ] {
        assert!(matches!(
            resolved.validate(rejected),
            Err(InferenceError::InvalidOutput(_))
        ));
    }

    request.context["mail"]["criteria"] = json!({});
    assert!(matches!(
        request.resolve(),
        Err(InferenceError::InvalidRequest(_))
    ));
    // Resolving an altered request cannot mutate an already bound context.
    assert_eq!(resolved.validate(allowed.clone()).unwrap(), allowed);
}

#[test]
fn frozen_version_cannot_use_another_schema_or_new_context() {
    let mut frozen = spec("galaris.dispatcher.active/v1", StructuredMode::Tool);
    frozen.json_schema = spec("galaris.dispatcher.active/v2", StructuredMode::Tool).json_schema;
    assert!(matches!(
        frozen.resolve(),
        Err(InferenceError::InvalidRequest(_))
    ));

    let mut binary = spec("galaris.process.binary-answer/v1", StructuredMode::Tool);
    binary.context.insert("decision".to_owned(), json!(true));
    assert!(matches!(
        binary.resolve(),
        Err(InferenceError::InvalidRequest(_))
    ));

    let mut missing = spec("galaris.dispatcher.active/v1", StructuredMode::Tool);
    missing.contract = "galaris.dispatcher.active/v3".to_owned();
    assert!(matches!(
        missing.resolve(),
        Err(InferenceError::InvalidRequest(_))
    ));
}

fn request(spec: StructuredOutputSpec) -> InferenceRequest {
    InferenceRequest {
        run_id: Uuid::new_v4(),
        llm_id: 1,
        origin: InferenceOrigin::Standalone,
        prompt: "Choose an execution path for a synthetic message.".to_owned(),
        system_prompt: "Choose a route.".to_owned(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Registered { spec },
        purpose: "test".to_owned(),
        deadline_seconds: None,
    }
}

struct ConversationDecision;

impl InferenceDriver for ConversationDecision {
    fn stream(&self, request: InferenceRequest) -> DriverStream {
        assert!(matches!(request.output, Output::Text));
        assert!(request.system_prompt.starts_with("Choose a route."));
        assert!(
            request
                .system_prompt
                .contains("ConversationDispatchDecision")
        );
        assert!(request.system_prompt.contains("\"route\""));
        Box::pin(futures_util::stream::iter([Ok(DriverEvent::Completed(
            Completion {
                text: "Result follows:\r\n```json\r\n  {\"route\":\"END\",\"language\":\" FR \"}\r\n```"
                    .to_owned(),
                usage: Usage {
                    requests: 1,
                    ..Usage::default()
                },
                ..Completion::default()
            },
        ))]))
    }
}

#[tokio::test]
async fn prompted_conversation_uses_text_transport_and_one_normalized_terminal_result() {
    let request = request(spec(
        "galaris.dispatcher.conversation/v2",
        StructuredMode::Prompted,
    ));
    let events = InferenceFacade::stream(&ConversationDecision, request)
        .collect::<Vec<_>>()
        .await;
    let [AgentEvent::Result { result }] = events.as_slice() else {
        panic!("Expected exactly one terminal result.");
    };
    assert!(result.success);
    assert_eq!(result.system_prompt, "Choose a route.");
    assert_eq!(result.usage.requests, 1);
    assert_eq!(
        result.metadata["output_contract"],
        "galaris.dispatcher.conversation/v2"
    );
    assert_eq!(
        result.structured_output,
        Some(json!({"route":"END","language":"fr","effort":"standard"}))
    );
}

struct InvalidPromptedDecision {
    finish: &'static str,
    response: &'static str,
}

impl InferenceDriver for InvalidPromptedDecision {
    fn stream(&self, _: InferenceRequest) -> DriverStream {
        Box::pin(futures_util::stream::iter([Ok(DriverEvent::Completed(
            Completion {
                text: self.response.to_owned(),
                finish_reason: Some(self.finish.to_owned()),
                ..Completion::default()
            },
        ))]))
    }
}

#[tokio::test]
async fn prompted_correction_preserves_original_history_and_distinguishes_provider_failure() {
    use crate::app::inference::contracts::{PromptMessage, PromptRole};

    let mut request = request(spec(
        "galaris.dispatcher.conversation/v2",
        StructuredMode::Prompted,
    ));
    request.history.push(PromptMessage {
        role: PromptRole::User,
        content: "Earlier synthetic turn".to_owned(),
    });
    let prompt = request.prompt.clone();
    for (finish, response, correctable) in [
        ("stop", "not-json", true),
        (
            "stop",
            "```json\n{\"route\":\"END\"}\n```\n```json\n{\"route\":\"EXEC\"}\n```",
            true,
        ),
        ("stop", r#"{"route":"PLAN"}"#, true),
        ("length", r#"{"route":"EXEC"#, false),
        ("content_filter", "blocked", false),
        ("error", "Provider failure", false),
    ] {
        let driver = InvalidPromptedDecision { finish, response };
        let mut events = InferenceFacade::physical_stream(
            &driver,
            request.clone(),
            tokio_util::sync::CancellationToken::new(),
        );
        let Some(PhysicalAgentEvent::Result { result, retry }) = events.next().await else {
            panic!("Expected a terminal physical result.");
        };
        assert!(events.next().await.is_none());
        assert!(!result.success);
        assert_eq!(retry.is_some(), correctable);
        if let Some(retry) = retry {
            retry.apply_to(&mut request);
        }
    }
    assert_eq!(request.prompt, prompt);
    assert_eq!(request.history.len(), 8);
    assert_eq!(
        request
            .history
            .iter()
            .filter(|message| message.role == PromptRole::User && message.content == prompt)
            .count(),
        1,
    );
    assert_eq!(request.history[2].content, "not-json");
    assert_eq!(request.history[3].role, PromptRole::OutputRetryFeedback);
    assert!(request.history[3].content.contains("not valid JSON"));
    assert!(request.history[4].content.contains(r#"{"route":"END"}"#));
    assert!(request.history[4].content.contains(r#"{"route":"EXEC"}"#));
    assert_eq!(request.history[5].role, PromptRole::OutputRetryFeedback);
    assert_eq!(request.history[6].content, r#"{"route":"PLAN"}"#);
    assert!(request.history[7].content.contains("/route"));
}

struct ProcessDecision {
    uses_output_tool: bool,
}

impl InferenceDriver for ProcessDecision {
    fn stream(&self, request: InferenceRequest) -> DriverStream {
        let Output::ToolJson { name, schema } = request.output else {
            panic!("Expected conversion into a driver result tool.");
        };
        assert_eq!(name, "final_result");
        assert!(schema["properties"]["output"].get("title").is_none());
        assert_eq!(schema["additionalProperties"], false);
        let output = json!({"output":{"ready":true}});
        Box::pin(futures_util::stream::iter([Ok(DriverEvent::Completed(
            Completion {
                structured_output: self.uses_output_tool.then(|| output.clone()),
                text: output.to_string(),
                finish_reason: self.uses_output_tool.then(|| "tool_calls".to_owned()),
                ..Completion::default()
            },
        ))]))
    }
}

#[tokio::test]
async fn registered_process_tool_validates_arguments_and_requires_a_real_tool_result() {
    for uses_output_tool in [true, false] {
        let request = request(spec("galaris.process.work-answer/v1", StructuredMode::Tool));
        let result = InferenceFacade::run(&ProcessDecision { uses_output_tool }, request).await;
        assert_eq!(result.success, uses_output_tool);
        assert_eq!(
            result.structured_output,
            uses_output_tool.then(|| json!({"output":{"ready":true}}))
        );
    }
}
