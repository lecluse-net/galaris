use rig_core::completion::{CompletionRequest, Effort, Reasoning};
use serde_json::{Map, Value, json};


/// Together inherits the normal Chat sampling controls, but does not accept
/// the OpenAI user field. Parallel execution only makes sense with tools.
pub fn apply_chat_control(
    request: &mut CompletionRequest,
    field: &str,
    value: &Value,
) -> bool {
    match field {
        "user" => true,
        "parallel_tool_calls" if request.tools.is_empty() => true,
        "presence_penalty"
        | "frequency_penalty"
        | "logit_bias"
        | "logprobs"
        | "top_logprobs"
        | "stop"
        | "parallel_tool_calls"
        | "stream_options" => {
            set_control(request, field, value.clone());
            true
        }
        _ => false,
    }
}

pub fn normalize_reasoning(controls: &mut Map<String, Value>) {
    if let Some(reasoning) = controls.remove("reasoning") {
        if let Some(effort) = reasoning.get("effort") {
            controls
                .entry("reasoning_effort")
                .or_insert_with(|| effort.clone());
        }
    }
}

/// Use the bridge's five wire grades on every configured Together model.
pub fn adapt_chat_request(request: &mut CompletionRequest) {
    let effort = match request.options.reasoning.take() {
        Some(Reasoning::Off) => Some("none"),
        Some(Reasoning::Effort(Effort::Minimal | Effort::Low)) => Some("low"),
        Some(Reasoning::Effort(Effort::Medium)) => Some("medium"),
        Some(Reasoning::Effort(Effort::High)) => Some("high"),
        Some(Reasoning::Effort(Effort::XHigh | Effort::Max)) => Some("max"),
        _ => None,
    };
    if let Some(effort) = effort {
        set_control(request, "reasoning_effort", json!(effort));
    }
    request.temperature = request.temperature.map(|value| value.max(0.0));
}

fn set_control(request: &mut CompletionRequest, field: &str, value: Value) {
    if let Some(fields) = request
        .additional_params
        .get_or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
    {
        fields.insert(field.into(), value);
    }
}
