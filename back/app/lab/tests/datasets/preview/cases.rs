#[test]
fn preview_resolves_the_reference_prompts_without_inference() {
    // Synthetic inputs passed through the historical registry and resolve_input.
    for (key, value, expected) in [
        (
            "planner",
            json!("Prepare plan"),
            r#"{
  "label": "",
  "language": "en",
  "shared_context": "",
  "can_clarify": true,
  "origin": "",
  "tool_catalog": [],
  "tool_catalog_version": "",
  "result_contract": {},
  "delivery_owner": "",
  "max_depth": 3,
  "max_leaves": 12,
  "history": [],
  "clarifications": [],
  "objective": "Prepare plan"
}"#,
        ),
        (
            "goal_tracking",
            json!({"status":"done"}),
            r#"{
  "title": "",
  "description": "",
  "sequence": 1,
  "latest_work_objective": "",
  "referrer": {},
  "referrer_max_reminders": 3,
  "tracking_content": "",
  "cycle_result": {
    "status": "done",
    "result": ""
  }
}"#,
        ),
        (
            "outcome_reflection",
            json!({"terminal_status":"SUCCESS"}),
            r#"{"label":"","objective":"","owner_agent_id":null,"language":"en","driver_code":"","model_code":"","effort":"","route":"","injected_memory_ids":[],"terminal_status":"SUCCESS","final_result":"","normalized_error":"","observations":[]}"#,
        ),
    ] {
        let result = resolve(
            key,
            json!({"system_prompt":"Synthetic"}),
            json!({}),
            &json!({"variable_value":value}),
        )
        .unwrap();
        assert_eq!(result["candidate_prompt"], expected, "{key}");
        if key == "planner" {
            let system = result["system_prompt"].as_str().unwrap();
            for setting in ["max_depth: 3", "max_leaves: 12", "allow_clarification: true"] {
                assert!(system.lines().any(|line| line == setting), "{setting}");
            }
        }
    }
    assert!(
        resolve(
            "planner",
            json!({}),
            json!({}),
            &json!({"variable_value":"x","context":{"max_depth":99}})
        )
        .is_err()
    );
}

#[test]
fn preview_keeps_the_complete_reference_analysis_in_long_sections() {
    let result = resolve(
        "work_analysis",
        json!({}),
        json!({}),
        &json!({"variable_value":{"evidence_notes":format!("start{}end","é".repeat(3001))}}),
    )
    .unwrap();
    let candidate = result["candidate_prompt"].as_str().unwrap();
    assert!(
        candidate.contains("answer in French.")
            && candidate.contains("start")
            && candidate.contains(&"é".repeat(3001))
            && !candidate.contains("section truncated")
            && candidate.contains("end")
    );
    assert!(
        resolve(
            "work_analysis",
            json!({}),
            json!({}),
            &json!({"variable_value":{"agent_configuration":{}}})
        )
        .is_err()
    );
}

#[test]
fn preview_resolves_the_reference_messages_with_canonical_speakers() {
    for (key, context, example) in [
        (
            "topic_classification",
            json!({"initial_topic":null,"message_context":[]}),
            r#"{"messages":[{"messenger_message_id":null,"external_message_id":"","platform":"","service_id":null,"service_code":"","sender_id":null,"sender_external_id":"","sender_display_name":"","sender_contact_id":null,"sender_contact_label":null,"sender_agent_id":null,"sender_is_ai":false,"recipient_id":null,"recipient_external_id":"","room_id":null,"room_external_id":"","room_kind":"group","text":"Hello","resource_uris":[],"file_ids":[],"attachments":[],"reply_to_external_id":null,"timestamp":0}],"initial_topic":null}"#,
        ),
        (
            "memory_extraction",
            json!({"topic":{"title":"Trip"},"history":[],"speaker_context":[{"role":"assistant"}]}),
            r#"{"source_kind":"conversation_round","source_at":null,"timezone":"UTC","topic":{"title":"Trip"},"history":[],"current":[{"occurred_at":null,"speaker_name":"Agent","speaker_kind":"AI","text":"Hello","evidence":[]}],"work_trace":null,"existing_memories":[]}"#,
        ),
    ] {
        let result = resolve(
            key,
            json!({"system_prompt":"Synthetic"}),
            json!({}),
            &json!({"variable_value":["Hello"],"context":context}),
        )
        .unwrap();
        let zone = result["native_input"]["timezone"].as_str().unwrap_or("UTC");
        assert_eq!(
            result["candidate_prompt"],
            example.replace("\"UTC\"", &format!("\"{zone}\""))
        );
    }
}

#[test]
fn preview_resolves_the_reference_dispatcher_only_when_a_choice_exists() {
    let item = json!({"variable_value":"Plan"});
    let resolve_dispatch =
        |raw: Value| resolve("dispatcher", json!({"system_prompt":"Test"}), raw, &item).unwrap();
    let fixed = resolve_dispatch(json!({"forced_route":"PLAN","forced_effort":"high"}));
    assert_eq!(fixed["system_prompt"], "");
    assert_eq!(fixed["candidate_prompt"], "");
    let chat = resolve_dispatch(json!({"message_platform":"chat","shared_context":"scope"}));
    assert_eq!(
        chat["candidate_prompt"],
        r#"<conversation_context>
<current_message>
Interlocutor: Plan
</current_message>
</conversation_context>

scope"#
    );
    let work = resolve_dispatch(json!({"forced_route":"EXEC"}));
    assert_eq!(work["candidate_prompt"], "Objective: Plan");
    assert_eq!(
        work["system_prompt"]
            .as_str()
            .unwrap()
            .matches("## WORK ORGANIZATION")
            .count(),
        1
    );
    assert!(
        !work["system_prompt"]
            .as_str()
            .unwrap()
            .contains("- route=PLAN")
    );
}
