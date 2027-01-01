use axum::http::{HeaderMap, HeaderValue, header};
use serde_json::json;
use uuid::uuid;

use super::*;
use crate::bridge::claude_agent::{
    ToolHistoryEntry, tool_history_commitment, tool_history_commitment_for,
};
use team_directory::{TEAM_NOT_FOUND_MESSAGE, WIRE_NAME, input_schema};
use wire::{DirectoryAccess, Tools};

const LIST_READ: DirectoryAccess = DirectoryAccess::Read(DirectoryReads::LIST);
const LIST_ENABLED: Tools = Tools::EnabledDirectory {
    advertised: DirectoryReads::LIST,
    required: DirectoryReads::LIST,
};

// Produced with Python cryptography.fernet using an entirely synthetic key,
// timestamp, origin, and model, in the Python Deep credential field layout.
const PYTHON_TOKEN: &str = concat!(
    "galaris-deep-v1.gAAAAAAAAAABgQbXxoxaRC1UML46a3UaTeC-6HyskFoIaGxwyiaXvQh6DIPDYUYjgSZe4L-knvu1yY7y",
    "Nsdom_-dAS06znMdXUMn8U3rfn0BT3Zkq3f-ybQQXNsrtn5q3YhHCk0e08y26sXHG-k8Y49ggeurPYeTIC73Rk-SsF_lk",
    "SegpkVPh1BJdtKS0VcV_hbWC1yx4otJx841agcTnzSegwgGKa0zUtf6iwSyn3YaEu3kKTObXW63a4xQtZ1IF3NKt7kt9",
    "vWTw7NZeuFDT8qfUKhX9qb9r9IGsj8MT7u_C2-5jLri--M4zPNNyYZUnxnSoop_UP3vf6pwKMk2VWGyx-iC413cxRq",
    "Xh6fwlCivUo-dWE1wazf5BDyO0qk-Zg7vr87boClCPsfVVVspOfdiiS8vfQGH1H_Ho0bnnlaWXCi7lWieRkiVfcWND",
    "kGAd_MN56bwMn8uvUnAyhAWw-cnnaq-dA1TqQ7dU7eGFPqHqR8mZstVtdk=",
);

fn encryption() -> Encryption {
    Encryption::from_master_key(Some("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="), false)
        .unwrap()
}

fn body() -> Map<String, Value> {
    json!({
        "model": "claude-sonnet-4-6",
        "max_tokens": 64,
        "messages": [{"role": "user", "content": "Synthetic question"}],
    })
    .as_object()
    .unwrap()
    .clone()
}

#[test]
fn reads_python_credential_and_retains_server_model_and_scope() {
    let encryption = encryption();
    let origin = EmbeddedOrigin::decode(&encryption, PYTHON_TOKEN).unwrap();
    assert_eq!(
        origin.scope(),
        InferenceOrigin::Deep {
            session_id: uuid!("30000000-0000-4000-8000-000000000003"),
            submission_id: uuid!("20000000-0000-4000-8000-000000000002"),
        }
    );
    assert_eq!(
        origin.claims.attempt_id,
        uuid!("10000000-0000-4000-8000-000000000001")
    );
    assert_eq!(origin.gateway_model(), "claude-sonnet-4-6");
    assert_eq!(origin.claims.model_code, "synthetic-claude");
    assert_eq!(origin.claims.model_id, 11);
    assert_eq!(origin.claims.request_limit, Some(4));
    let reissued = origin.encode(&encryption).unwrap();
    assert_eq!(
        EmbeddedOrigin::decode(&encryption, &reissued).unwrap(),
        origin
    );
}

#[test]
fn credential_cannot_be_relabelled_rebound_or_extended() {
    let encryption = encryption();
    let payload = PYTHON_TOKEN.strip_prefix(DEEP_TOKEN).unwrap();
    for token in [
        format!("{WORK_TOKEN}{payload}"),
        format!("galaris-round-v1.{payload}"),
        format!("{DEEP_TOKEN}x{payload}"),
    ] {
        assert_eq!(
            EmbeddedOrigin::decode(&encryption, &token),
            Err(InferenceError::Forbidden)
        );
    }

    let raw = encryption.decrypt(payload).unwrap();
    let mut fields: Map<String, Value> =
        serde_json::from_str(raw.strip_prefix(DEEP_PAYLOAD).unwrap()).unwrap();
    for misplaced in ["work_id", "work_lease_token"] {
        fields.insert(misplaced.into(), Value::Null);
        let signed = encryption.encrypt(&format!("{DEEP_PAYLOAD}{}", json!(fields)));
        assert_eq!(
            EmbeddedOrigin::decode(&encryption, &format!("{DEEP_TOKEN}{signed}")),
            Err(InferenceError::Forbidden)
        );
        fields.remove(misplaced);
    }
    let service = json!({"service_id":1,"connection_id":2});
    fields.insert("team_directory_proposal".into(), service.clone());
    let signed = encryption.encrypt(&format!("{DEEP_PAYLOAD}{}", json!(fields)));
    let proposal = EmbeddedOrigin::decode(&encryption, &format!("{DEEP_TOKEN}{signed}")).unwrap();
    assert!(proposal.directory_access() == DirectoryAccess::Propose);
    fields.insert("team_directory".into(), service);
    let signed = encryption.encrypt(&format!("{DEEP_PAYLOAD}{}", json!(fields)));
    assert_eq!(
        EmbeddedOrigin::decode(&encryption, &format!("{DEEP_TOKEN}{signed}")),
        Err(InferenceError::Forbidden)
    );
}

#[test]
fn loopback_gateway_accepts_only_the_signed_model_and_lineage() {
    let encryption = encryption();
    let loopback = "127.0.0.1:8800".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {PYTHON_TOKEN}")).unwrap(),
    );
    let expected = EmbeddedOrigin::decode(&encryption, PYTHON_TOKEN).unwrap();
    assert_eq!(
        EmbeddedOrigin::authenticate_request(&encryption, loopback, &headers, Some(&body()))
            .unwrap(),
        expected
    );
    assert_eq!(
        EmbeddedOrigin::authenticate_request(
            &encryption,
            "192.0.2.7:8800".parse().unwrap(),
            &headers,
            Some(&body()),
        ),
        Err(InferenceError::Forbidden)
    );

    let mut alternative = body();
    alternative.insert("model".into(), json!("different-model"));
    assert_eq!(
        EmbeddedOrigin::authenticate_request(&encryption, loopback, &headers, Some(&alternative)),
        Err(InferenceError::Forbidden)
    );
    let mut overridden = body();
    overridden.insert("galaris_llm_id".into(), json!(11));
    assert_eq!(
        EmbeddedOrigin::authenticate_request(&encryption, loopback, &headers, Some(&overridden)),
        Err(InferenceError::Forbidden)
    );
    headers.insert("x-galaris-agent-run-id", HeaderValue::from_static("trace"));
    assert_eq!(
        EmbeddedOrigin::authenticate_request(&encryption, loopback, &headers, Some(&body())),
        Err(InferenceError::Forbidden)
    );
}

#[test]
fn only_the_effective_model_and_frozen_effort_are_written_to_the_native_body() {
    let mut body = body();
    body.insert("stream".into(), json!(true));
    body.insert("output_config".into(), json!({"effort":"low"}));
    body.insert(
        "thinking".into(),
        json!({"type":"adaptive","display":"updates"}),
    );
    let context = json!({"edits":[{"type":"clear_thinking_20251015","keep":"all"}]});
    body.insert("context_management".into(), context.clone());
    body.insert("messages".into(), json!([
        {"role":"assistant", "content":[
            {"type":"thinking", "thinking":"previous reasoning", "signature":"synthetic-signed-opaque"},
            {"type":"redacted_thinking", "data":"synthetic-opaque"},
        ]},
        {"role":"user", "content":[{"type":"text", "text":"Synthetic continuation", "cache_control":{"type":"ephemeral"}}]},
    ]));
    let expected_messages = body["messages"].clone();
    let (accepted, _) = wire::provider_body(
        body.clone(),
        "synthetic-claude",
        Some("high"),
        DirectoryAccess::None,
    )
    .unwrap();
    assert_eq!(accepted["messages"], expected_messages);
    assert_eq!(accepted["model"], "synthetic-claude");
    assert_eq!(accepted["output_config"]["effort"], "high");
    assert_eq!(accepted["context_management"], context);
    let (disabled, _) = wire::provider_body(
        body.clone(),
        "synthetic-claude",
        Some("none"),
        DirectoryAccess::None,
    )
    .unwrap();
    assert_eq!(disabled["thinking"], json!({"type": "disabled"}));
    assert!(!disabled.contains_key("context_management"));
    assert!(!disabled.contains_key("output_config"));
    body.insert(
        "tools".into(),
        json!([{"type":"web_search_20250305", "name":"web_search"}]),
    );
    assert!(matches!(
        wire::provider_body(body, "synthetic-claude", None, DirectoryAccess::None),
        Err(InferenceError::InvalidRequest(_))
    ));
}

#[test]
fn opus_host_context_stays_inside_the_gateway() {
    let mut body = body();
    let host = "# Environment\nYou have been invoked in the following environment: synthetic";
    body.insert("model".into(), json!("claude-opus-5-5"));
    body.insert("stream".into(), json!(true));
    body.insert("system".into(), json!("Use authorized resources."));
    body.insert("messages".into(), json!([
        {"role":"user","content":host},
        {"role":"system","content":[{"type":"text","text":host,"cache_control":{"type":"ephemeral"}}]},
        {"role":"assistant","content":"Synthetic reply"},
        {"role":"user","content":"Continue"},
        {"role":"system","content":host}
    ]));
    let (generation, _) = wire::provider_body(body.clone(), "synthetic", None, DirectoryAccess::None).unwrap();
    let (count, _) = wire::count_body(body, "synthetic", None, DirectoryAccess::None).unwrap();
    for request in [generation, count] {
        assert_eq!(request["system"], "Use authorized resources.");
        assert_eq!(request["messages"], json!([
            {"role":"user","content":host},{"role":"assistant","content":"Synthetic reply"},
            {"role":"user","content":"Continue"}
        ]));
    }
}

#[test]
fn count_requests_preserve_history_without_requesting_generation() {
    let mut body = body();
    body.insert("stream".into(), json!(true));
    body.insert("temperature".into(), json!(0.7));
    body.insert("messages".into(), json!([
        {"role":"user","content":"Synthetic earlier question"},
        {"role":"assistant","content":[
            {"type":"thinking","thinking":"Synthetic reasoning","signature":"opaque-fixture-signature"},
            {"type":"redacted_thinking","data":"opaque-fixture-data"},
            {"type":"text","text":"Synthetic earlier reply"},
        ]},
        {"role":"user","content":"Synthetic question"},
    ]));
    let history = body["messages"].clone();
    body.insert("max_tokens".into(), json!(u64::from(u32::MAX) + 1));
    let (generation, _) = wire::provider_body(
        body.clone(),
        "synthetic-claude",
        None,
        DirectoryAccess::None,
    )
    .unwrap();
    assert_eq!(generation["messages"], history);
    assert_eq!(generation["max_tokens"], u64::from(u32::MAX) + 1);
    let (request, _) =
        wire::count_body(body, "synthetic-claude", None, DirectoryAccess::None).unwrap();
    assert_eq!(request["messages"], history);
    assert_eq!(request["model"], "synthetic-claude");
    for generation_field in ["stream", "temperature", "max_tokens"] {
        assert!(!request.contains_key(generation_field));
    }
}

#[test]
fn both_routes_require_the_exact_signed_chat_image_and_keep_the_journal_textual() {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let mut large = vec![0; 1_000_001];
    large[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    assert!(ClaudeInputImage::new("image/png", large).is_ok());
    for (mime, data) in [
        ("image/png", &b"\x89PNG\r\n\x1a\nSynthetic PNG"[..]),
        ("image/jpeg", &b"\xff\xd8\xffSynthetic JPEG"[..]),
    ] {
        let image = ClaudeInputImage::new(mime, data.to_vec()).unwrap();
        let stamp = image.stamp();
        let mut request = body();
        request.insert("stream".into(), json!(true));
        request.get_mut("messages").unwrap()[0]["content"] = json!([
            {"type":"text","text":"Synthetic question"},
            image.content_block()
        ]);
        let expected_messages = request["messages"].clone();
        request.get_mut("messages").unwrap()[0]["content"][1]["cache_control"] =
            json!({"type":"ephemeral"});
        let validate = |request: Map<String, Value>, stamp| {
            [
                wire::provider_body_for_grant(
                    request.clone(),
                    "synthetic-claude",
                    None,
                    DirectoryAccess::None,
                    stamp,
                ),
                wire::count_body_for_grant(
                    request,
                    "synthetic-claude",
                    None,
                    DirectoryAccess::None,
                    stamp,
                ),
            ]
        };
        for result in validate(request.clone(), Some(&stamp)) {
            let (body, tools) = result.unwrap();
            assert!(tools == Tools::None);
            assert_eq!(body["messages"], expected_messages);
            let (journal, _) = wire::journal_request(&body, &embedded_authority());
            assert_eq!(
                journal["history"],
                json!([{"role":"user","content":"Synthetic question"}])
            );
            assert!(!journal.to_string().contains(&STANDARD.encode(data)));
        }
        for result in validate(request.clone(), None) {
            assert!(matches!(result, Err(InferenceError::Forbidden)));
        }
        let mut different_bytes = data.to_vec();
        *different_bytes.last_mut().unwrap() ^= 1;
        let mut changed = Value::Object(request);
        for (path, replacement) in [
            (
                "/messages/0/content/1/source/data",
                json!(STANDARD.encode(different_bytes)),
            ),
            (
                "/messages/0/content/1/source/media_type",
                json!("image/gif"),
            ),
            ("/messages/0/content/1/source/type", json!("url")),
            (
                "/messages/0/content/1/cache_control",
                json!({"type":"ephemeral","unexpected":"synthetic"}),
            ),
            ("/messages/0/content/1/type", json!("document")),
            (
                "/messages/0/content/1",
                json!({"type":"text","text":"Image omitted"}),
            ),
            ("/messages/0/role", json!("assistant")),
            ("/messages/0/content/0", image.content_block()),
        ] {
            let original = std::mem::replace(changed.pointer_mut(path).unwrap(), replacement);
            for result in validate(changed.as_object().unwrap().clone(), Some(&stamp)) {
                assert!(matches!(result, Err(InferenceError::Forbidden)), "{path}");
            }
            *changed.pointer_mut(path).unwrap() = original;
        }
        assert!(
            wire::provider_body_for_grant(
                changed.as_object().unwrap().clone(),
                "synthetic-claude",
                None,
                LIST_READ,
                Some(&stamp),
            )
            .is_err()
        );
    }
}

#[test]
fn only_one_signed_deep_directory_tool_and_its_paired_history_can_be_forwarded() {
    let mut body = body();
    body.insert("stream".into(), json!(true));
    body.insert(
        "tools".into(),
        json!([{
            "name": WIRE_NAME, "description": "caller supplied", "input_schema": {"type":"object"}
        }]),
    );
    let request = |body, access| wire::provider_body(body, "synthetic-claude", None, access);
    assert!(request(body.clone(), DirectoryAccess::None).is_err());
    let (accepted, tools) = request(body.clone(), LIST_READ).unwrap();
    assert!(tools == LIST_ENABLED);
    assert_eq!(accepted["tools"][0]["input_schema"], input_schema());
    assert_eq!(
        accepted["tools"][0]["description"],
        team_directory::DESCRIPTION
    );
    let mut wrong = body.clone();
    wrong.get_mut("tools").unwrap()[0]["type"] = json!("web_search_20250305");
    assert!(request(wrong, LIST_READ).is_err());
    let mut wrong = body.clone();
    wrong.get_mut("tools").unwrap()[0]["allowed_callers"] = json!(["code_execution"]);
    assert!(request(wrong, LIST_READ).is_err());
    let mut wrong = body.clone();
    wrong.get_mut("tools").unwrap()[0]["name"] = json!("mcp__galaris__team_delete");
    assert!(request(wrong, LIST_READ).is_err());
    let (proposal, tools) = request(body.clone(), DirectoryAccess::Propose).unwrap();
    assert!(tools == Tools::Proposal);
    assert_eq!(
        proposal["tool_choice"],
        json!({"type":"auto","disable_parallel_tool_use":true})
    );

    body.remove("tools");
    let history = json!([
        {"role":"assistant", "content":[{"type":"tool_use","id":"toolu_fixture","name":WIRE_NAME,"input":{}}]},
        {"role":"user", "content":[{"type":"tool_result","tool_use_id":"toolu_fixture","content":[
            {"type":"text","text":"Synthetic teams"}]}]},
    ]);
    body.insert("messages".into(), history.clone());
    assert!(request(body.clone(), DirectoryAccess::None).is_err());
    assert!(request(body.clone(), DirectoryAccess::Propose).is_err());
    let (accepted, tools) = request(body.clone(), LIST_READ).unwrap();
    assert!(
        tools
            == Tools::EnabledDirectory {
                advertised: DirectoryReads::NONE,
                required: DirectoryReads::LIST,
            }
    );
    assert_eq!(accepted["messages"], history);
    let opaque = format!("clé:{}", "a".repeat(501));
    let mut extended = body.clone();
    let messages = extended.get_mut("messages").unwrap();
    messages[0]["content"][0]["id"] = json!(opaque);
    messages[1]["content"][0]["tool_use_id"] = json!(opaque);
    let (preserved, _) = request(extended.clone(), LIST_READ).unwrap();
    assert_eq!(preserved["messages"], extended["messages"]);
    for invalid in ["", " ", "id\0suffix"] {
        let messages = extended.get_mut("messages").unwrap();
        messages[0]["content"][0]["id"] = json!(invalid);
        messages[1]["content"][0]["tool_use_id"] = json!(invalid);
        assert!(request(extended.clone(), LIST_READ).is_err());
    }
    body.get_mut("messages").unwrap()[1]["content"][0]["tool_use_id"] = json!("toolu_unrelated");
    assert!(request(body, LIST_READ).is_err());
}

#[test]
fn work_tools_cannot_leak_into_deep_or_admit_parallel_or_ungranted_commands() {
    use crate::app::mcp::native::console::work::WorkTool;
    let exec = WorkTool::from_name("console_exec").unwrap();
    let grant = WorkGrant::only(exec.clone());
    let mut origin = EmbeddedOrigin::decode(&encryption(), PYTHON_TOKEN).unwrap();
    origin.claims.work_tools = Some(grant);
    assert!(origin.validate().is_err());
    let mut request = body();
    request.insert("stream".into(), json!(true));
    request.insert("tools".into(), json!([{
        "name":exec.wire_name(),"description":"untrusted","input_schema":{"type":"object"}
    }]));
    let admit = |body, access| wire::provider_body(body, "synthetic-claude", None, access);
    assert!(admit(request.clone(), DirectoryAccess::None).is_err());
    assert!(admit(request.clone(), LIST_READ).is_err());
    let (forwarded, tools) = admit(request.clone(), DirectoryAccess::Work(grant)).unwrap();
    let WorkTool::Command(op) = exec else { unreachable!() };
    assert_eq!(forwarded["tools"][0]["input_schema"], op.schema());
    assert_eq!(forwarded["tools"][0]["description"], op.tool().description);
    assert_eq!(forwarded["tool_choice"]["disable_parallel_tool_use"], true);
    for name in ["Bash", WIRE_NAME, "mcp__galaris__console_start"] {
        request.get_mut("tools").unwrap()[0]["name"] = json!(name);
        assert!(admit(request.clone(), DirectoryAccess::Work(grant)).is_err());
    }
    let start = json!({"type":"message_start", "message":{"content":[],"usage":{"input_tokens":11}}});
    let frame = |index, name: &str| json!({"type":"content_block_start","index":index,
        "content_block":{"type":"tool_use","id":format!("toolu_{index}"),"name":name,"input":{"command":"pwd"}}});
    let mut blocked = receipt(tools.clone());
    observe(&mut blocked, &start).unwrap();
    assert!(observe(&mut blocked, &frame(0,"mcp__galaris__console_start")).is_err());
    let mut allowed = receipt(tools);
    observe(&mut allowed, &start).unwrap();
    observe(&mut allowed, &frame(0,&exec.wire_name())).unwrap();
    assert!(observe(&mut allowed, &frame(1,&exec.wire_name())).is_err());
    let mut history = body();
    history.insert("messages".into(), json!([
        {"role":"assistant","content":[{"type":"tool_use","id":"toolu_one","name":exec.wire_name(),"input":{"command":"pwd"}}]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_one","content":"synthetic"}]}
    ]));
    assert_eq!(wire::console_history(&history).unwrap().len(),1);
    history.insert("stream".into(), json!(true));
    let result = &mut history.get_mut("messages").unwrap()[1]["content"][0];
    result["is_error"] = json!(true);
    result["content"] = json!(
        "synthetic\n\n<system-reminder>\n<total_tokens>123456789012345678901 tokens left</total_tokens>\n</system-reminder>"
    );
    let (clean, _) = admit(history.clone(), DirectoryAccess::Work(grant)).unwrap();
    assert_eq!(clean["messages"][1]["content"][0]["content"], "synthetic");
    history.get_mut("messages").unwrap()[1]["content"][0]["tool_use_id"]=json!("toolu_other");
    assert!(wire::console_history(&history).is_err());
}

#[test]
fn resuming_an_approval_admits_only_the_committed_tool_history() {
    let args = json!({"limit":1,"search":"synthetic"});
    let result = "The human authorization did not permit this tool call.";
    let change = ToolHistoryEntry {
        id: "toolu_synthetic".into(),
        arguments: args.as_object().unwrap().clone(),
        content: result.into(),
        is_error: true,
    };
    let mode = DirectoryAccess::Resume(tool_history_commitment(&[change]).unwrap());
    let request = json!({
        "stream":true, "max_tokens":64, "tools":[],
        "messages":[
            {"role":"user","content":"Synthetic turn"},
            {"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_synthetic","name":WIRE_NAME,"input":args}
            ]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_synthetic","is_error":true,
                 "content":[{"type":"text","text":result}]},
                {"type":"text","text":"Continue"}
            ]}
        ]
    });
    let as_body = |value: &Value| value.as_object().unwrap().clone();
    let (_, tool_mode) = wire::provider_body(as_body(&request), "effective", None, mode).unwrap();
    assert!(tool_mode == Tools::History);
    assert!(wire::count_body(as_body(&request), "effective", None, mode).is_ok());

    for (pointer, value) in [
        ("/messages/1/content/0/id", json!("toolu_other")),
        ("/messages/1/content/0/input/search", json!("guessed")),
        ("/messages/2/content/0/is_error", json!(false)),
        (
            "/messages/2/content/0/content/0/text",
            json!("{\"items\":[]}"),
        ),
        (
            "/tools",
            json!([{"name":WIRE_NAME,"input_schema":input_schema()}]),
        ),
    ] {
        let mut tampered = request.clone();
        *tampered.pointer_mut(pointer).unwrap() = value;
        assert!(matches!(
            wire::provider_body(as_body(&tampered), "effective", None, mode),
            Err(InferenceError::Forbidden)
        ));
        assert!(matches!(
            wire::count_body(as_body(&tampered), "effective", None, mode),
            Err(InferenceError::Forbidden)
        ));
    }
}

#[test]
fn members_approval_binds_advertisement_and_resumed_roster_to_the_exact_tool() {
    let read = DirectoryRead::Members;
    let mut proposal = body();
    proposal.insert("stream".into(), json!(true));
    proposal.insert(
        "tools".into(),
        json!([{"name":read.wire_name(),"input_schema":{}}]),
    );
    let (forwarded, tools) = wire::provider_body(
        proposal.clone(),
        "synthetic-claude",
        None,
        DirectoryAccess::ProposeScoped(DirectoryRead::Members, DirectoryReads::MEMBERS),
    )
    .unwrap();
    assert!(
        tools
            == Tools::ScopedProposal {
                read: DirectoryRead::Members,
                advertised: DirectoryReads::MEMBERS
            }
    );
    assert_eq!(forwarded["tools"][0]["input_schema"], read.schema());
    assert!(
        wire::provider_body(proposal, "synthetic-claude", None, DirectoryAccess::Propose).is_err()
    );

    let mut both = DirectoryReads::LIST;
    both.insert(DirectoryRead::Members);
    let mut mixed = body();
    mixed.insert("stream".into(), json!(true));
    mixed.insert(
        "tools".into(),
        json!([
            {"name":WIRE_NAME,"input_schema":{}},
            {"name":read.wire_name(),"input_schema":{}}
        ]),
    );
    mixed.insert(
        "messages".into(),
        json!([
            {"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_before","name":WIRE_NAME,"input":{"limit":1}}
            ]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_before","content":[
                    {"type":"text","text":"Exact List receipt\n"},
                    {"type":"text","text":"Synthetic SDK annotation"}
                ]}
            ]}
        ]),
    );
    let (forwarded, tools) = wire::provider_body(
        mixed,
        "effective",
        None,
        DirectoryAccess::ProposeScoped(DirectoryRead::Members, both),
    )
    .unwrap();
    assert!(
        tools
            == Tools::ScopedProposal {
                read: DirectoryRead::Members,
                advertised: both
            }
    );
    assert_eq!(
        wire::list_history(&forwarded).unwrap()[0].content,
        "Exact List receipt"
    );

    let args = json!({"team_id":9,"kind":"agent","limit":1});
    let result = r#"{"items":[]}"#;
    let commitment = tool_history_commitment_for(
        &[ToolHistoryEntry {
            id: "toolu_synthetic".into(),
            arguments: args.as_object().unwrap().clone(),
            content: result.into(),
            is_error: false,
        }],
        read,
    )
    .unwrap();
    let request = json!({
        "stream":true, "max_tokens":64, "tools":[],
        "messages":[
            {"role":"user","content":"Synthetic turn"},
            {"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_synthetic","name":read.wire_name(),"input":args}
            ]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_synthetic","content":result}
            ]}
        ]
    });
    let as_body = |value: &Value| value.as_object().unwrap().clone();
    let resume = DirectoryAccess::ResumeMembers(commitment);
    assert!(wire::provider_body(as_body(&request), "effective", None, resume).is_ok());
    assert!(
        wire::provider_body(
            as_body(&request),
            "effective",
            None,
            DirectoryAccess::Resume(commitment)
        )
        .is_err()
    );
    for (pointer, replacement) in [
        ("/messages/1/content/0/name", json!(WIRE_NAME)),
        ("/messages/1/content/0/input/team_id", json!(10)),
        ("/messages/2/content/0/tool_use_id", json!("toolu_forged")),
        ("/messages/2/content/0/content", json!("Forged roster")),
        (
            "/tools",
            json!([{"name":read.wire_name(),"input_schema":{}}]),
        ),
    ] {
        let mut tampered = request.clone();
        *tampered.pointer_mut(pointer).unwrap() = replacement;
        assert!(wire::provider_body(as_body(&tampered), "effective", None, resume).is_err());
    }
}

#[test]
fn members_wire_contains_only_the_receipt_text_and_rejects_nontext_results() {
    let mut reads = DirectoryReads::LIST;
    reads.insert(DirectoryRead::Members);
    let access = DirectoryAccess::Read(reads);
    let name = DirectoryRead::Members.wire_name();
    let mut request = body();
    request.insert("stream".into(), json!(true));
    request.insert(
        "messages".into(),
        json!([
            {"role":"assistant","content":[
                {"type":"tool_use","id":"toolu_members_fixture","name":name,"input":{"team_id":7}}
            ]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_members_fixture","content":[
                {"type":"text","text":"{\"items\":[]}\n"},
                    {"type":"text","text":"Synthetic SDK annotation"},
                ]}
            ]}
        ]),
    );
    let (forwarded, _) =
        wire::provider_body(request.clone(), "synthetic-claude", None, access).unwrap();
    assert_eq!(
        forwarded["messages"][1]["content"][0]["content"],
        json!([{"type":"text","text":"{\"items\":[]}"}]),
    );
    let history = wire::member_history(&forwarded).unwrap();
    let [(receipt, is_error)] = history.as_slice() else {
        panic!("one exact Members receipt");
    };
    assert_eq!(receipt.id, "toolu_members_fixture");
    assert_eq!(receipt.arguments.get("team_id"), Some(&json!(7)));
    assert_eq!(receipt.content, "{\"items\":[]}");
    assert!(!is_error);

    let mut missing = request.clone();
    let result = &mut missing.get_mut("messages").unwrap()[1]["content"][0];
    result["is_error"] = json!(true);
    result["content"][0]["text"] = json!(format!("{TEAM_NOT_FOUND_MESSAGE}\n"));
    let (forwarded, _) = wire::provider_body(missing, "synthetic-claude", None, access).unwrap();
    let history = wire::member_history(&forwarded).unwrap();
    let [(receipt, is_error)] = history.as_slice() else {
        panic!("one exact Members error receipt");
    };
    assert_eq!(receipt.content, TEAM_NOT_FOUND_MESSAGE);
    assert!(is_error);
    assert_eq!(
        forwarded["messages"][1]["content"][0]["content"],
        json!([{"type":"text","text":TEAM_NOT_FOUND_MESSAGE}]),
    );

    let mut malformed = forwarded;
    malformed.get_mut("messages").unwrap()[1]["content"][0]["is_error"] = json!("true");
    assert!(wire::member_history(&malformed).is_err());

    let mut missing = request.clone();
    let result = &mut missing.get_mut("messages").unwrap()[1]["content"][0];
    result["is_error"] = json!(true);
    let sdk_error = |text, tokens| {
        format!(
            "{text}\n\n<system-reminder>\n<total_tokens>{tokens} tokens left</total_tokens>\n</system-reminder>"
        )
    };
    for count in ["14999985", "123456789012345678901"] {
        missing.get_mut("messages").unwrap()[1]["content"][0]["content"] =
            json!(sdk_error(TEAM_NOT_FOUND_MESSAGE, count));
        let (forwarded, _) =
            wire::provider_body(missing.clone(), "synthetic-claude", None, access).unwrap();
        assert_eq!(
            forwarded["messages"][1]["content"][0]["content"],
            TEAM_NOT_FOUND_MESSAGE,
        );
        assert_eq!(forwarded["messages"][1]["content"][0]["is_error"], true);
    }
    for forged in [
        sdk_error("Some roster", "14999985"),
        sdk_error(TEAM_NOT_FOUND_MESSAGE, "14999985 and private data"),
        sdk_error(TEAM_NOT_FOUND_MESSAGE, ""),
    ] {
        missing.get_mut("messages").unwrap()[1]["content"][0]["content"] = json!(forged);
        assert!(wire::provider_body(missing.clone(), "synthetic-claude", None, access).is_err());
    }

    request.get_mut("messages").unwrap()[1]["content"][0]["content"][1]["type"] = json!("image");
    assert!(wire::provider_body(request, "synthetic-claude", None, access).is_err());
}

fn observe(
    receipt: &mut wire::Receipt,
    payload: &Value,
) -> Result<Option<crate::app::inference::contracts::AIMessage>, InferenceError> {
    let frame = receipt
        .frames(format!("data: {payload}\n\n").as_bytes())
        .remove(0);
    receipt.observe(&frame)
}

#[test]
fn native_directory_tool_frame_requires_an_advertised_tool_and_valid_arguments() {
    let valid_start = json!({"type":"content_block_start", "index":0,
        "content_block":{"type":"tool_use", "name":WIRE_NAME, "id":"toolu_synthetic", "input":{}}});
    let start =
        json!({"type":"message_start", "message":{"content":[],"usage":{"input_tokens":11}}});
    let delta = |text| {
        json!({"type":"content_block_delta", "index":0,
        "delta":{"type":"input_json_delta", "partial_json":text}})
    };
    let block_stop = json!({"type":"content_block_stop", "index":0});
    for mode in [Tools::None, Tools::History] {
        let mut receipt = receipt(mode);
        observe(&mut receipt, &start).unwrap();
        assert!(observe(&mut receipt, &valid_start).is_err());
    }
    for invalid_kind in ["server_tool_use", "mcp_tool_use"] {
        let mut receipt = receipt(LIST_ENABLED);
        observe(&mut receipt, &start).unwrap();
        let mut invalid = valid_start.clone();
        invalid["content_block"]["type"] = json!(invalid_kind);
        assert!(observe(&mut receipt, &invalid).is_err());
    }
    let mut delegated = receipt(LIST_ENABLED);
    observe(&mut delegated, &start).unwrap();
    let mut invalid_delegation = valid_start.clone();
    invalid_delegation["content_block"]["caller"] = json!({"type":"code_execution"});
    assert!(observe(&mut delegated, &invalid_delegation).is_err());
    let mut proposal = receipt(Tools::Proposal);
    observe(&mut proposal, &start).unwrap();
    assert!(observe(&mut proposal, &valid_start).is_ok());
    let mut second = valid_start.clone();
    second["index"] = json!(1);
    second["content_block"]["id"] = json!("toolu_duplicate_proposal");
    assert!(observe(&mut proposal, &second).is_err());

    let mut invalid = receipt(LIST_ENABLED);
    observe(&mut invalid, &start).unwrap();
    observe(&mut invalid, &valid_start).unwrap();
    observe(&mut invalid, &delta(r#"{"offset":-1}"#)).unwrap();
    assert!(observe(&mut invalid, &block_stop).is_err());

    let mut allowed = receipt(LIST_ENABLED);
    observe(&mut allowed, &start).unwrap();
    observe(&mut allowed, &valid_start).unwrap();
    observe(&mut allowed, &delta(r#"{"search":"#)).unwrap();
    observe(&mut allowed, &delta(r#""synthetic","limit":2}"#)).unwrap();
    let message = observe(&mut allowed, &block_stop).unwrap().unwrap();
    assert_eq!(message.tool_name.as_deref(), Some(team_directory::NAME));
    assert_eq!(
        message.tool_call_external_id.as_deref(),
        Some("toolu_synthetic")
    );
    assert_eq!(message.tool_arguments.unwrap()["limit"], 2);
    observe(
        &mut allowed,
        &json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},
        "usage":{"output_tokens":5}}),
    )
    .unwrap();
    observe(&mut allowed, &json!({"type":"message_stop"})).unwrap();
    assert!(allowed.is_terminal() && allowed.result.success);
    assert_eq!(allowed.result.usage.tool_calls, 1);
}

fn receipt(tools: Tools) -> wire::Receipt {
    let (_journal, result) = wire::journal_request(&body(), &embedded_authority());
    wire::Receipt::new(result, tools)
}

fn embedded_authority() -> EmbeddedAuthority {
    EmbeddedAuthority {
        origin: InferenceOrigin::Deep {
            session_id: uuid!("30000000-0000-4000-8000-000000000003"),
            submission_id: uuid!("20000000-0000-4000-8000-000000000002"),
        },
        requester_user_id: Some(23),
        run_id: uuid!("20000000-0000-4000-8000-000000000002"),
        agent_id: 7,
        model_id: 11,
        model_code: "synthetic-claude".into(),
        reasoning_effort: Some("high".into()),
        request_limit: Some(4),
        lease_until: chrono::Utc::now(),
        purpose: "conversation.deep",
        correlation_ref: "synthetic-correlation".into(),
    }
}

#[test]
fn native_frames_preserve_opaque_response_blocks_and_settle_usage_before_terminal() {
    let mut receipt = receipt(Tools::None);
    let fixture = [
        json!({"type":"message_start", "message":{"usage":{"input_tokens":11,"output_tokens":1,
            "cache_read_input_tokens":9,"cache_creation_input_tokens":5}}}),
        json!({"type":"content_block_start", "index":0, "content_block":{"type":"thinking","thinking":""}}),
        json!({"type":"content_block_delta", "index":0, "delta":{"type":"thinking_delta","thinking":"Réflexion"}}),
        json!({"type":"content_block_delta", "index":0, "delta":{"type":"signature_delta","signature":"synthetic-opaque"}}),
        json!({"type":"content_block_stop", "index":0}),
        json!({"type":"content_block_start", "index":1, "content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta", "index":1, "delta":{"type":"text_delta","text":"Réponse"}}),
        json!({"type":"content_block_stop", "index":1}),
        json!({"type":"message_delta", "delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}),
        json!({"type":"message_stop"}),
    ];
    let mut transcript = String::new();
    let mut committed = Vec::new();
    for payload in fixture {
        let frame = format!(
            "event: {}\r\ndata: {payload}\r\n\r\n",
            payload["type"].as_str().unwrap()
        );
        for bytes in frame.as_bytes().chunks(3) {
            for frame in receipt.frames(bytes) {
                if let Some(message) = receipt.observe(&frame).unwrap() {
                    committed.push(message);
                }
                transcript.push_str(&wire::encode_frame(&frame));
            }
        }
    }
    assert!(receipt.is_terminal());
    assert!(receipt.result.success);
    assert_eq!(receipt.result.result, "Réponse");
    assert_eq!(receipt.result.usage.input_tokens, 25);
    assert_eq!(receipt.result.usage.output_tokens, 7);
    assert_eq!(committed.len(), 2);
    assert_eq!(committed[0].tool_name.as_deref(), Some("thinking"));
    assert!(transcript.contains("synthetic-opaque"));
    assert!(
        committed
            .iter()
            .all(|message| !message.content.contains("synthetic-opaque"))
    );
    assert_eq!(receipt.finish_reason.as_deref(), Some("end_turn"));
}

#[test]
fn large_split_events_survive_the_claude_stream() {
    let mut receipt = receipt(Tools::None);
    let prefix = format!("data: {}", " ".repeat(2 * 1024 * 1024 + 1));
    assert!(receipt.frames(prefix.as_bytes()).is_empty());
    let mut frames = receipt.frames(b"{\"type\":\"message_start\",\"message\":{}}\n\n");
    assert_eq!(frames.len(), 1);
    receipt.observe(&frames.remove(0)).unwrap();
}

#[test]
fn upstream_cannot_issue_tools_or_close_without_a_terminal_reason() {
    for invalid in [
        json!({"type":"content_block_start", "index":0, "content_block":{"type":"tool_use","id":"synthetic","name":"rogue"}}),
        json!({"type":"message_stop"}),
    ] {
        let mut receipt = receipt(Tools::None);
        let start = receipt
            .frames(b"data: {\"type\":\"message_start\",\"message\":{}}\n\n")
            .remove(0);
        receipt.observe(&start).unwrap();
        let frame = receipt
            .frames(format!("data: {invalid}\n\n").as_bytes())
            .remove(0);
        assert!(matches!(
            receipt.observe(&frame),
            Err(InferenceError::Protocol(_))
        ));
        assert!(!receipt.is_terminal());
    }
}

#[test]
fn interrupted_stream_keeps_visible_partial_output_in_the_receipt() {
    let mut receipt = receipt(Tools::None);
    let fixture = concat!(
        "data: {\"type\":\"message_start\",\"message\":{}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Partial reply\"}}\n\n",
    );
    for frame in receipt.frames(fixture.as_bytes()) {
        assert!(receipt.observe(&frame).unwrap().is_none());
    }
    receipt.preserve_partial();
    assert_eq!(receipt.result.messages.len(), 1);
    assert_eq!(receipt.result.messages[0].content, "Partial reply");
    assert_eq!(receipt.result.messages[0].stream_complete, Some(false));
    assert!(!receipt.is_terminal());
}

#[tokio::test]
async fn work_gateway_diagnostics_isolate_concurrent_denials_and_preserve_responses() {
    use axum::{http::StatusCode, response::IntoResponse};
    use gateway::{WorkDiagnostic, authenticated, diagnose, stage};

    let id = Uuid::new_v4();
    let denied = async {
        authenticated(Scope::Work(id));
        stage("tool_history_format");
        tokio::task::yield_now().await;
        (StatusCode::FORBIDDEN, "Synthetic private detail").into_response()
    };
    let mut reports = Vec::new();
    let mut early = Vec::new();
    let (response, _) = tokio::join!(
        diagnose(denied, |report| reports.push(report)),
        diagnose(async { StatusCode::FORBIDDEN.into_response() }, |report| early.push(report)),
    );
    assert_eq!(reports, [WorkDiagnostic { work: Some(id), stage: "tool_history_format" }]);
    assert_eq!(early, [WorkDiagnostic { work: None, stage: "authentication" }]);
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&bytes[..], b"Synthetic private detail");
    for status in [StatusCode::OK, StatusCode::BAD_REQUEST, StatusCode::TOO_MANY_REQUESTS] {
        let response = diagnose(async { status.into_response() }, |_| panic!("Unexpected denial")).await;
        assert_eq!(response.status(), status);
    }
}
