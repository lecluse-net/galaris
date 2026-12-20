//! One immutable descriptor per mechanism for the editor, MCP and workers.
//! Fingerprints use the full registry's original numeric representation.
use serde::Serialize;
use serde_json::Value;
use std::sync::LazyLock;

pub(super) static REGISTRY: LazyLock<Vec<Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("mechanisms.json")).expect("Lab mechanisms")
});

pub(super) fn mechanism(key: &str) -> Option<&'static Value> {
    REGISTRY.iter().find(|item| item["key"] == key)
}

// Only these fields belong to the editor contract. Keep references into
// the canonical entries instead of retaining a second copy of the schemas.
#[derive(Serialize)]
pub(super) struct EditorMechanism {
    key: &'static Value,
    contract: &'static Value,
    configuration_schema: &'static Value,
    algorithm: &'static Value,
    input_format: &'static Value,
    output_format: &'static Value,
    source_import: &'static Value,
    executor: &'static Value,
}

pub(super) static EDITOR: LazyLock<Vec<EditorMechanism>> = LazyLock::new(|| {
    REGISTRY
        .iter()
        .map(|m| EditorMechanism {
            key: &m["key"],
            contract: &m["contract"],
            configuration_schema: &m["configuration_schema"],
            algorithm: &m["algorithm"],
            input_format: &m["input_format"],
            output_format: &m["output_format"],
            source_import: &m["source_import"],
            executor: &m["executor"],
        })
        .collect()
});

pub(super) static MEMORY_INPUT: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("datasets/memory_input.json")).expect("Lab memory input")
});

pub(super) static PROCESS_DATASET: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("mcp/process_dataset.json")).expect("Lab process dataset")
});
