//! OpenRouter Responses transcripts for the one mounted Documentation read.

use serde_json::{Value, json};

use super::openrouter;
use crate::responses::{GatewayFunction, complete_serial_tool_sse};

pub(crate) const TOOL: &str = "documentation_catalog";

pub(super) fn body(history: &Value, instructions: &str, answer: bool) -> Option<Value> {
    if !answer {
        return openrouter::body(history, instructions);
    }
    let messages = history.as_array()?;
    let (public, pair) = messages.split_at(messages.len().checked_sub(2)?);
    let [proposal, result] = pair else {
        return None;
    };
    let use_tool = GatewayFunction::completed(proposal, TOOL)?;
    let result_fields = result.as_object()?;
    let canonical_output = result["output"]
        .as_str()
        .filter(|output| output.len() <= 64 * 1024)?;
    let parsed = serde_json::from_str::<Value>(canonical_output).ok()?;
    if use_tool.arguments != json!({})
        || result_fields.len() != 3
        || result["type"] != "function_call_output"
        || result["call_id"] != use_tool.call_id
        || parsed["uri"] != "galaris://documentation/"
        || !parsed["pages"].as_u64().is_some_and(|pages| pages > 0)
    {
        return None;
    }
    let mut body = openrouter::body(&Value::Array(public.to_vec()), instructions)?;
    body["input"].as_array_mut()?.extend_from_slice(pair);
    Some(body)
}

pub(super) fn receipt(stream: &[u8]) -> Result<(String, Value), &'static str> {
    // Both branches inspect the same completed response. No retry or second
    // provider exchange is authorized by a failure of either decoder.
    if let Ok(receipt) = openrouter::receipt(stream) {
        return Ok(receipt);
    }
    let (text, terminal) = complete_serial_tool_sse(stream, TOOL)?;
    let Some([item]) = terminal["output"].as_array().map(Vec::as_slice) else {
        return Err("OpenRouter did not complete the bound Documentation read proposal");
    };
    if GatewayFunction::completed(item, TOOL).is_none_or(|call| call.arguments != json!({})) {
        return Err("OpenRouter did not complete the bound Documentation read proposal");
    }
    let mut receipt = openrouter::accounting_receipt(&terminal)?;
    receipt["output"] = terminal["output"].clone();
    Ok((text, receipt))
}
