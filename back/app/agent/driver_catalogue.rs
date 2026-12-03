//! Executor identities and their availability on the standalone Agent host.
//! An unavailable historical identity is still describable on an existing
//! Agent. Listing it does not provision a runtime or change its assignment.

use serde::Serialize;

pub const DEFAULT_FOR_CREATION: &str = "internal";

#[derive(Clone, Copy, Serialize)]
struct Descriptor {
    name: &'static str,
    label_key: &'static str,
    manages_runtime: bool,
    transport: &'static str,
    supports_streaming: bool,
    supports_cancellation: bool,
    use_planner: bool,
    execution_efforts: &'static [&'static str],
    uses_llm_calls: bool,
}

const EMBEDDED: Descriptor = Descriptor {
    name: DEFAULT_FOR_CREATION,
    label_key: "agent.harnessInternal",
    manages_runtime: false,
    transport: "embedded",
    supports_streaming: true,
    supports_cancellation: true,
    use_planner: true,
    execution_efforts: &["high", "standard"],
    uses_llm_calls: true,
};

const DESCRIPTORS: [Descriptor; 5] = [
    EMBEDDED,
    Descriptor {
        name: "claude_embedded",
        label_key: "agent.harnessClaudeEmbedded",
        ..EMBEDDED
    },
    Descriptor {
        name: "rust_task_pilot",
        label_key: "agent.harnessRust",
        ..EMBEDDED
    },
    Descriptor {
        name: "openai_messages",
        label_key: "agent.driverOpenAIMessages",
        transport: "",
        use_planner: false,
        execution_efforts: &["standard"],
        uses_llm_calls: false,
        ..EMBEDDED
    },
    Descriptor {
        name: "hermes",
        label_key: "agent.driverHermes",
        manages_runtime: true,
        transport: "",
        use_planner: false,
        ..EMBEDDED
    },
];

#[derive(Serialize)]
pub struct DriverInfo {
    #[serde(flatten)]
    descriptor: Descriptor,
    available: bool,
    default_for_creation: bool,
    enabled: bool,
    configured: bool,
    ready: bool,
    reason: Option<&'static str>,
}

/// A driver is ready here only if this host can actually admit an Agent that
/// uses it. No provider request, manager probe or Python registry is needed.
pub fn for_standalone() -> [DriverInfo; 5] {
    DESCRIPTORS.map(|descriptor| {
        let native = descriptor.name == DEFAULT_FOR_CREATION;
        DriverInfo {
            descriptor,
            available: native,
            default_for_creation: native,
            // These declarations have no global enable switch or required
            // deployment settings. Runtime readiness is host-specific.
            enabled: true,
            configured: true,
            ready: native,
            reason: (!native).then_some("Driver is unavailable in the standalone server"),
        }
    })
}
