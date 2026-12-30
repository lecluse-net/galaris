use super::*;

#[test]
fn browser_tool_validation_stays_scoped_to_the_registered_operation() {
    let name = "browser_type";
    let schema = browser::schema(name);
    let mut args = json!({"session_id":Uuid::new_v4(),"ref":"e4","text":"synthetic"});
    assert!(validate(name, &json!({}), &args).is_err());
    assert!(validate(name, &schema, &args).is_ok());
    args["text"] = json!("a".repeat(20_001));
    assert!(validate(name, &schema, &args).is_ok());
    for (name, args) in [
        (
            "browser_open",
            json!({"url": format!("https://example.invalid/{}", "u".repeat(4097)),
                                "viewport_width":4096,"viewport_height":128}),
        ),
        (
            "browser_press",
            json!({"session_id":Uuid::new_v4(),"key":"."}),
        ),
    ] {
        assert!(validate(name, &browser::schema(name), &args).is_ok());
    }
    assert!(validate("browser_click", &schema, &args).is_err());
    args["ref"] = json!("invalid");
    assert!(validate(name, &schema, &args).is_err());
}

#[test]
fn full_browser_observation_binds_the_target_beyond_old_envelope_limits() {
    let id = Uuid::new_v4();
    let plan = Plan {
        agent: 1,
        work: Uuid::new_v4(),
        run: Uuid::new_v4(),
        connection: 2,
        expected: None,
        operation: "action",
        body: json!({"session_id":id, "ref":"e4", "settings":{"executor_timeout_seconds":65.5}}),
    };
    let mut observed = json!({"session_id":id, "revision":1, "url":"https://example.invalid",
        "ref":"e4", "target":"x".repeat(2_000_001), "settings":{}});
    let parsed = plan
        .observation(&serde_json::to_vec(&observed).unwrap())
        .unwrap();
    let digest = Plan::digest(&parsed).unwrap();
    assert_eq!(parsed, observed);
    observed["target"] = json!(format!("{}y", "x".repeat(2_000_000)));
    assert_ne!(Plan::digest(&observed).unwrap(), digest);
    observed["session_id"] = json!(Uuid::new_v4());
    assert!(
        plan.observation(&serde_json::to_vec(&observed).unwrap())
            .is_err()
    );
}
