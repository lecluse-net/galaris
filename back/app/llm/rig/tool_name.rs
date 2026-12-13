use std::sync::Arc;

use futures_util::StreamExt;
use rig_core::{
    driver::{Exchange, Opening, Transport},
    error::ProviderError,
    providers::openai::wire::Chat,
    wire::{Encoded, WireFrame},
};
use rig_reqwest::ReqwestClient;
use serde_json::Value;

#[derive(Clone)]
pub(super) struct ToolNameFragments {
    transport: ReqwestClient,
    expected: Arc<str>,
}

impl ToolNameFragments {
    pub(super) fn new(transport: ReqwestClient, expected: Arc<str>) -> Self {
        Self {
            transport,
            expected,
        }
    }
}

impl Transport<Chat> for ToolNameFragments {
    fn send(&self, payload: Encoded, exchange: Exchange) -> Opening<WireFrame> {
        let opening = Transport::<Chat>::send(&self.transport, payload, exchange);
        let expected = self.expected.clone();
        Opening::new(async move {
            let opened = opening.await?;
            Ok(opened.map_frames(move |frames| {
                let mut identity = ToolIdentity::Unseen;
                frames.map(move |frame| amend_frame(frame?, &expected, &mut identity))
            }))
        })
    }
}

enum ToolIdentity {
    Unseen,
    Unindexed,
    Indexed(IndexedTool),
}

struct IndexedTool {
    choice: u64,
    tool: u64,
    call_id: String,
    prefix_len: Option<usize>,
}

// Rig's Chat decoder locks the name when the first nonempty fragment arrives.
// In single-output-tool mode, wait until the bytes from the same call form its exact name.
fn amend_frame(
    frame: WireFrame,
    expected: &str,
    identity: &mut ToolIdentity,
) -> Result<WireFrame, ProviderError> {
    let Ok(mut body) = serde_json::from_slice::<Value>(frame.as_bytes()) else {
        return Ok(frame);
    };
    let Some(choices) = body.get_mut("choices").and_then(Value::as_array_mut) else {
        return Ok(frame);
    };
    let mut changed = false;
    for choice in choices {
        let index = choice.get("index").and_then(Value::as_u64);
        let Some(calls) = choice
            .pointer_mut("/delta/tool_calls")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for call in calls {
            changed |= amend_call(call, index, expected, identity)?;
        }
    }
    Ok(if changed {
        WireFrame::Text(body.to_string())
    } else {
        frame
    })
}

fn amend_call(
    call: &mut Value,
    choice: Option<u64>,
    expected: &str,
    identity: &mut ToolIdentity,
) -> Result<bool, ProviderError> {
    let indexes = choice.zip(call.get("index").and_then(Value::as_u64));
    let id = call.get("id").and_then(Value::as_str);
    if matches!(identity, ToolIdentity::Unseen) {
        *identity = match indexes.zip(id.filter(|id| !id.is_empty() && *id != "null")) {
            Some(((choice, tool), id)) => ToolIdentity::Indexed(IndexedTool {
                choice,
                tool,
                call_id: id.to_owned(),
                prefix_len: None,
            }),
            None => ToolIdentity::Unindexed,
        };
    }
    let ToolIdentity::Indexed(indexed) = identity else {
        return Ok(false);
    };
    if indexes != Some((indexed.choice, indexed.tool)) || id.is_some_and(|id| id != indexed.call_id)
    {
        return Err(ProviderError::Response(
            "Ambiguous structured tool identity".into(),
        ));
    }
    let Some(function) = call.get_mut("function").and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let Some(name) = function
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
    else {
        return Ok(false);
    };
    if indexed.prefix_len == Some(expected.len()) && name == expected {
        return Ok(false);
    }
    let remaining = &expected[indexed.prefix_len.unwrap_or_default()..];
    if !remaining.starts_with(name) {
        return Err(ProviderError::Response(
            "Invalid structured tool identity".into(),
        ));
    }
    let prefix_len = indexed.prefix_len.unwrap_or_default() + name.len();
    let rewrites_full_name = indexed.prefix_len.is_some();
    indexed.prefix_len = Some(prefix_len);
    if prefix_len < expected.len() {
        function.remove("name");
        Ok(true)
    } else if rewrites_full_name {
        function.insert("name".into(), Value::from(expected));
        Ok(true)
    } else {
        Ok(false)
    }
}
