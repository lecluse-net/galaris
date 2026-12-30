use super::*;
use serde_json::json;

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
