use super::*;
use serde_json::json;

#[test]
fn driver_policy_recognizes_declared_drivers_without_checking_readiness() {
    let internal = DriverPolicy::for_driver(None).unwrap();
    assert!(internal.use_planner && internal.supports_high_effort && internal.uses_llm_calls);
    assert_eq!(DriverPolicy::for_driver(Some(" internal ")), Ok(internal));
    assert_eq!(DriverPolicy::for_driver(Some("CLAUDE_EMBEDDED")), Ok(internal));
    let external = DriverPolicy::for_driver(Some("openai_messages")).unwrap();
    assert!(!external.use_planner && !external.supports_high_effort && !external.uses_llm_calls);
    for provider in PROVIDERS {
        let policy = DriverPolicy::for_driver(Some(provider.driver)).unwrap();
        let routing = RoutingCapabilities::from(policy);
        assert_eq!(routing.use_planner, policy.use_planner);
        assert_eq!(routing.supports_high_effort, policy.supports_high_effort);
        assert_eq!(routing.uses_llm_calls, policy.uses_llm_calls);
    }
    for driver in [" ", "retired-runtime"] {
        assert_eq!(DriverPolicy::for_driver(Some(driver)), Err(UnknownDriver));
    }
}

#[test]
fn storage_reconciles_legacy_limits_without_relaxing_the_api() {
    for (stored, expected) in [
        (json!({"max_parallel_tasks": 3}), Some(3)),
        (json!({"max_parallel_tasks": null}), None),
        (
            json!({"max_parallel_tasks": 3, "max_parallel_work_items": null}),
            None,
        ),
        (json!({"max_parallel_work_items": 5}), Some(5)),
    ] {
        let policy = ExecutionPolicy::from_storage(stored).unwrap();
        assert_eq!(policy.max_parallel_work_items, expected);
        let serialized = serde_json::to_value(policy).unwrap();
        assert_eq!(serialized["max_parallel_work_items"], json!(expected));
        assert!(serialized.get("max_parallel_tasks").is_none());
    }
    assert!(
        serde_json::from_value::<ExecutionPolicy>(json!({"max_parallel_tasks": 3})).is_err()
    );
    assert!(matches!(
        ExecutionPolicy::from_storage(json!({"max_parallel_tasks": 0})),
        Err(Error::InvalidStoredPolicy)
    ));
    assert!(matches!(
        ExecutionPolicy::from_storage(json!({"disabled_capabilities": ["checkpoints"]})),
        Err(Error::InvalidStoredPolicy)
    ));
}

#[test]
fn streaming_support_does_not_enable_remote_resume() {
    let provider = PROVIDERS
        .iter()
        .find(|provider| provider.code == "openai_messages")
        .unwrap();
    let stored =
        ExecutionPolicy::from_storage(json!({"disabled_capabilities": ["resume"]})).unwrap();
    assert!(provider.allows_restricting("resume"));
    assert!(!provider.allows_restricting("voice_calling"));
    let read = describe(provider, stored, 7);
    assert!(
        read.descriptor
            .policy
            .disabled_capabilities
            .contains("resume")
    );
    assert_eq!(read.descriptor.effective, BTreeSet::from(["execute","streaming"]));
    assert_eq!(
        read.pipeline_policy.execution_efforts,
        vec![Effort::Standard]
    );
}

#[test]
fn driver_catalogue_keeps_executor_order_without_provider_aliases() {
    let drivers = describe_drivers(Readiness {
        configured: true,
        reason: None,
    });
    assert_eq!(
        drivers.iter().map(|driver| driver.name).collect::<Vec<_>>(),
        ["internal", "claude_embedded", "openai_messages"],
    );
    let native = &drivers[0];
    assert!(native.enabled && native.configured && native.ready && native.available);
    assert!(native.supports_streaming && native.supports_cancellation);
    assert_eq!(native.transport, "embedded");
    assert_eq!(native.execution_efforts, ["high", "standard"]);
    assert!(native.default_for_creation);
    let claude = &drivers[1];
    assert!(!claude.default_for_creation && claude.available);
    assert!(drivers[2].available && drivers[2].ready);
    assert!(drivers[2].supports_streaming && drivers[2].supports_cancellation);
    assert!(drivers.iter().all(|driver| !driver.manages_runtime));
}

#[test]
fn an_unready_claude_is_unavailable_without_changing_the_default() {
    let reason = Some("The embedded Claude runtime is unavailable.");
    for configured in [false, true] {
        let drivers = describe_drivers(Readiness { configured, reason });
        let claude = &drivers[1];
        assert!(drivers[0].available && drivers[0].default_for_creation);
        assert!(!claude.default_for_creation && claude.enabled);
        assert!(!claude.ready && !claude.available);
        assert_eq!(claude.configured, configured);
        assert_eq!(claude.reason, reason);
    }
}

#[test]
fn messages_transport_preserves_unset_deadlines_and_configured_limits() {
    use crate::bridge::openai_messages::ExecutionPolicy as TransportPolicy;

    let defaults = TransportPolicy::from(ExecutionPolicy::default());
    assert_eq!(defaults.execution_timeout_seconds, None);
    assert_eq!(defaults.idle_timeout_seconds, None);

    let policy = ExecutionPolicy {
        execution_timeout_seconds: Some(90.5),
        idle_timeout_seconds: Some(11.25),
        stream_close_timeout_seconds: 7.5,
        max_message_bytes: 123_456,
        max_result_bytes: 345_678,
        max_stream_bytes: 876_543,
        ..Default::default()
    };
    let transport = TransportPolicy::from(policy.clone());
    assert_eq!(transport.execution_timeout_seconds, policy.execution_timeout_seconds);
    assert_eq!(transport.idle_timeout_seconds, policy.idle_timeout_seconds);
    assert_eq!(transport.stream_close_timeout_seconds, policy.stream_close_timeout_seconds);
    assert_eq!(transport.max_message_bytes, policy.max_message_bytes);
    assert_eq!(transport.max_result_bytes, policy.max_result_bytes);
    assert_eq!(transport.max_stream_bytes, policy.max_stream_bytes);
}
