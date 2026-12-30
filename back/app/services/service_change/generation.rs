//! Text-only media generation for a visible MCP principal. Provider, runtime
//! and managed destination are fixed by the admission contract.
use crate::app::multimedia::contracts::{Operation, Request as MediaRequest};

use super::*;

pub(super) fn schema(operation: Operation) -> Value {
    let mut fields = json!({
        "prompt":{"type":"string","minLength":1},
        "destination":{"type":"string","const":"file://"},
        "duration":{"type":["integer","null"],"minimum":1,"default":null},
        "invocation_key":{"type":["string","null"],"minLength":1,"default":null}
    });
    match operation {
        Operation::SoundGenerate => fields["loop"] = json!({"type":"boolean","default":false}),
        Operation::MusicGenerate => {
            fields["instrumental"] = json!({"type":"boolean","default":false});
            fields["lyrics"] = json!({"type":["string","null"],"default":null});
            fields["title"] = json!({"type":"string","default":""});
            fields["style"] = json!({"type":"string","default":""});
            let line = json!({"type":"string","minLength":1});
            let styles = json!({"type":"array","items":line});
            let section = json!({
                "type":"object","additionalProperties":false,"required":["name","duration_ms"],
                "properties":{
                    "name":{"type":"string","minLength":1},
                    "duration_ms":{"type":"integer","minimum":1},
                    "lyrics":{"type":"array","items":line},
                    "styles":styles,"avoid_styles":styles
                }
            });
            fields["composition"] = json!({
                "type":["object","null"],"default":null,"required":["sections"],"additionalProperties":false,
                "properties":{
                    "sections":{"type":"array","minItems":1,"items":section},
                    "styles":styles,"avoid_styles":styles
                }
            });
        }
        _ => return Value::Bool(false),
    }
    json!({"type":"object","additionalProperties":false,"required":["prompt","destination"],"properties":fields})
}

pub(super) fn decode(
    operation: Operation,
    args: &Value,
) -> Result<(MediaRequest, Option<String>), InferenceError> {
    let mut fields = args.as_object().ok_or(INVALID)?.clone();
    if fields
        .remove("destination")
        .as_ref()
        .and_then(Value::as_str)
        != Some("file://")
    {
        return Err(INVALID);
    }
    let invocation = match fields.remove("invocation_key") {
        None | Some(Value::Null) => None,
        Some(Value::String(key))
            if !key.trim().is_empty() && !key.contains('\0') =>
        {
            Some(key)
        }
        _ => return Err(INVALID),
    };
    fields.insert("model".into(), json!("configured"));
    fields.insert("operation".into(), json!(operation));
    let request: MediaRequest =
        serde_json::from_value(Value::Object(fields)).map_err(|_| INVALID)?;
    if !request.valid() {
        return Err(INVALID);
    }
    Ok((request, invocation))
}

impl Request {
    pub(crate) fn generation(&self) -> Result<(MediaRequest, Option<String>), InferenceError> {
        let Op::Generation(operation) = self.op else {
            return Err(DENIED);
        };
        if self.work.is_some() {
            return Err(DENIED);
        }
        decode(operation, &self.args)
    }
}

pub(super) fn preview(name: &str, args: &Value) -> String {
    let mut fields = args.clone();
    if let Some(fields) = fields.as_object_mut() {
        fields.remove("invocation_key");
    }
    format!("{name} → file:// · {fields}")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

#[cfg(test)]
#[path = "../tests/service_change/generation/mod.rs"]
mod tests;
