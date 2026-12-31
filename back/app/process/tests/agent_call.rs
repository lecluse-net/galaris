use super::*;

#[test]
fn explicit_identifiers_take_precedence_over_embedded_defaults() {
    let run = Uuid::new_v4();
    let mut context: AgentCorrelation = serde_json::from_value(json!({
        "galaris_process_run_id": run,
        "galaris_engine_run_id": "explicit"
    })).unwrap();
    let fields = json!({
        "process_run_id": Uuid::new_v4(), "run_id": "embedded",
        "workflow_id": 42, "correlation_id": "trace"
    });
    assert!(context.consume(&format!("galaris_process_context:{fields}")).unwrap());
    assert_eq!(context.run, Some(run));
    assert_eq!(context.engine.as_deref(), Some("explicit"));
    assert_eq!(context.workflow.as_deref(), Some("42"));
    assert_eq!(context.correlation.as_deref(), Some("trace"));
}

#[test]
fn ordinary_text_is_preserved_and_invalid_run_ids_are_rejected() {
    let mut context = AgentCorrelation::default();
    assert!(!context.consume("instructions").unwrap());
    assert!(!context.consume("galaris_process_context:invalid").unwrap());
    assert!(context.consume(r#"galaris_process_context:{"process_run_id":"invalid"}"#).is_err());
}
