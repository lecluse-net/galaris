//! Provider-neutral execution output. Owners decide when a confirmed outcome
//! may be published. This contract does not grant authority to publish it.

use std::borrow::Cow;

use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AIMessage<'a> {
    Text {
        content: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        stream_id: Option<&'a str>,
    },
}

/// Normalized result shared by the existing unversioned inference and versioned
/// execution envelopes. Neither serialization changes publication authority.
#[derive(Debug, Serialize)]
pub struct AIResult<'a, Message = AIMessage<'a>> {
    #[serde(skip_serializing_if = "Option::is_none")]
    schema_version: Option<&'static str>,
    pub success: bool,
    pub result: Cow<'a, str>,
    pub messages: Vec<Message>,
    prompt: &'a str,
    system_prompt: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_time: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    structured_output: Option<Value>,
    cost: f64,
    usage: Value,
    pub tools_used: Vec<Cow<'a, str>>,
    pub metadata: Value,
}

impl<'a> AIResult<'a> {
    pub fn confirmed_text(
        result: &'a str,
        prompt: &'a str,
        system_prompt: &'a str,
        cost: f64,
        usage: Value,
        tools_used: &'a [&'a str],
        metadata: Value,
    ) -> Self {
        Self {
            schema_version: Some("galaris.execution-result/v1"),
            success: true,
            result: result.into(),
            messages: vec![AIMessage::Text {
                content: result,
                stream_id: None,
            }],
            prompt,
            system_prompt,
            execution_time: None,
            structured_output: None,
            cost,
            usage,
            tools_used: tools_used.iter().map(|name| Cow::Borrowed(*name)).collect(),
            metadata,
        }
    }
}

impl<'a, Message> AIResult<'a, Message> {
    pub fn inference(prompt: &'a str, system_prompt: &'a str, usage: Value) -> Self {
        Self {
            schema_version: None,
            success: false,
            result: Cow::Borrowed(""),
            messages: Vec::new(),
            prompt,
            system_prompt,
            execution_time: Some(0.0),
            structured_output: Some(Value::Null),
            cost: 0.0,
            usage,
            tools_used: Vec::new(),
            metadata: Value::Object(Default::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn terminal_text_keeps_public_wire_contract_and_accounting() {
        let usage = json!({"input_tokens": 33, "output_tokens": 9, "tool_calls": 1});
        let metadata = json!({"run_id": "same-admitted-run", "agent_id": 7});
        let result = AIResult::confirmed_text(
            "Texte confirmé",
            "input",
            "system",
            0.125,
            usage.clone(),
            &["task_get"],
            metadata.clone(),
        );
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({
                "schema_version": "galaris.execution-result/v1", "success": true,
                "result": "Texte confirmé", "prompt": "input", "system_prompt": "system",
                "cost": 0.125, "usage": usage, "tools_used": ["task_get"], "metadata": metadata,
                "messages": [{"type": "text", "content": "Texte confirmé"}]
            })
        );
    }
}
