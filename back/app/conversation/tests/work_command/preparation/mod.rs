use super::*;

#[test]
fn direct_submit_preserves_the_python_action_key_for_the_admitted_command() {
    let (effort, demand) = parse_directive(" @WORK  @exec\t@HIGH Synthetic  demand \n ", false)
        .expect("explicit high effort without an effect directive");
    assert_eq!(effort, Some(Effort::High));
    assert_eq!(demand, "Synthetic demand");
    assert_eq!(
        direct_action_key(&demand, effort, None, Some("EXEC")),
        "direct-submit:588a0c08338a2bd598364484754b8450",
    );
    assert!(parse_directive("@exec @high Synthetic demand", true).is_some());
    assert!(parse_directive("@exec @high Synthetic demand", false).is_none());
    assert_eq!(
        super::super::parse_directive("@exec @high Synthetic demand", false),
        Some((Some(Effort::High), "Synthetic demand".into()))
    );
    assert_eq!(
        parse_directive("@work @exec @high @approve Synthetic demand", false),
        Some((Some(Effort::High), "Synthetic demand".to_owned()))
    );
    let body = format!("@eff @topic @deep @steer {}", "x".repeat(100_001));
    assert_eq!(
        parse_directive(&format!("@work {body}"), false).unwrap().1,
        body
    );
    assert!(parse_directive("@work @exec @standard @plan Synthetic demand", false).is_none());
    assert!(parse_directive("@work @plan @standard Synthetic demand", false).is_none());
    assert_eq!(
        parse_directive("@work @plan Synthetic demand", false),
        Some((Some(Effort::High), "Synthetic demand".into()))
    );
}

#[test]
fn bare_work_keeps_both_dispatch_controls_unset() {
    assert!(parse_directive("Explain `@work` to me", false).is_none());
    assert_eq!(
        parse_directive("@work Explain « @plan »", false),
        Some((None, "Explain « @plan »".into()))
    );
    for (text, hidden) in [
        (" @WORK Synthetic\t demand", false),
        (" @effort Synthetic\t demand", false),
        (" @work @effort Synthetic\t demand", false),
        ("Synthetic demand", true),
    ] {
        let (effort, demand) = parse_directive(text, hidden).unwrap();
        assert_eq!(effort, None);
        assert_eq!(demand, "Synthetic demand");
        assert_eq!(
            direct_action_key(&demand, effort, None, None),
            "direct-submit:975f0c75dcf87e6ddf1e03f205efec62",
        );
    }
    for (text, effort) in [
        ("@work @exec demand", None),
        ("@work @high demand", Some(Effort::High)),
        ("@plan demand", Some(Effort::High)),
        ("@work @standard demand", Some(Effort::Standard)),
    ] {
        assert_eq!(
            parse_directive(text, false),
            Some((effort, "demand".into()))
        );
    }
    for text in [
        "@work",
        "@task Synthetic demand",
        "@work @exec @plan demand",
    ] {
        assert!(parse_directive(text, false).is_none());
    }
    assert!(parse_directive("Synthetic demand", false).is_none());
}

#[test]
fn frozen_effort_accepts_existing_explicit_values_and_requires_a_field_for_auto() {
    let seal = WorkObjectiveSeal {
        topic_id: None,
        contact: None,
        external_target: None,
        kind: "work_objective".into(),
        round: RoundClaim {
            round_id: Uuid::new_v4(),
            attempt_id: Uuid::new_v4(),
            lease_token: Uuid::new_v4(),
            agent_id: 1,
            model_id: 2,
            model_code: "synthetic-model".into(),
            reasoning_effort: None,
            request_limit: Some(17),
        },
        input_id: Uuid::new_v4(),
        source_digest: source_digest("@work @exec @standard Synthetic demand"),
        role_id: None,
        effort: Some(Effort::Standard),
        reasoning_effort_override: None,
    };
    let mut frozen = json!(seal);
    assert_eq!(frozen["effort"], "standard");
    assert_eq!(
        WorkObjectiveSeal::deserialize(&frozen).unwrap().effort,
        Some(Effort::Standard),
    );
    frozen["effort"] = Value::Null;
    assert_eq!(
        WorkObjectiveSeal::deserialize(&frozen).unwrap().effort,
        None
    );
    frozen.as_object_mut().unwrap().remove("effort");
    assert!(WorkObjectiveSeal::deserialize(&frozen).is_err());
}

#[test]
fn a_closed_text_preparation_cannot_manufacture_write_targets() {
    let mut candidate = json!({"label":"Synthetic title","objective":"<p>Some context.</p>","write_targets":[]});
    assert!(validate_candidate(&candidate).is_ok());
    candidate["objective"] = json!("<p><em>Some context.");
    let repaired = validated_context(&candidate).unwrap();
    assert_eq!(repaired.objective, "<p>Some context.</p>");
    candidate["objective"] = json!("<script>hidden</script>");
    assert!(validate_candidate(&candidate).is_err());
    candidate["objective"] = json!("<p>document&#58;//synthetic ![image](local)</p>");
    candidate["write_targets"] = json!([{"target":"document://synthetic"}]);
    candidate["label"] = json!("字".repeat(401));
    let text = validated_context(&candidate).unwrap();
    assert_eq!(text.label.chars().count(), 400);
    assert!(text.objective.contains("document://synthetic"));
    assert!(!text.objective.contains("<img"));
    let long = json!({"objective": "x".repeat(200_001)});
    assert!(
        jsonschema::validator_for(&output_schema())
            .unwrap()
            .is_valid(&long)
    );
    assert!(
        validated_context(&long)
            .unwrap()
            .objective
            .contains(&"x".repeat(200_001))
    );
}
