//! Text-only media generation for a visible MCP principal. Provider, runtime
//! and managed destination are fixed by the admission contract.
use crate::app::multimedia::contracts::{Operation, Request as MediaRequest};

use super::*;

pub(super) fn schema(operation: Operation) -> Value {
    let mut fields = json!({
        "prompt":{"type":"string","minLength":1,"maxLength":10000},
        "destination":{"type":"string","const":"file://"},
        "duration":{"type":["integer","null"],"minimum":1,"maximum":600,"default":null},
        "invocation_key":{"type":["string","null"],"minLength":1,"maxLength":255,"default":null}
    });
    match operation {
        Operation::SoundGenerate => fields["loop"] = json!({"type":"boolean","default":false}),
        Operation::VideoGenerate => {
            for key in ["resolution", "aspect_ratio"] {
                fields[key] = json!({"type":["string","null"],"maxLength":20,"default":null});
            }
        }
        Operation::MusicGenerate => {
            fields["instrumental"] = json!({"type":"boolean","default":false});
            fields["lyrics"] = json!({"type":["string","null"],"maxLength":5000,"default":null});
            fields["title"] = json!({"type":"string","maxLength":100,"default":""});
            fields["style"] = json!({"type":"string","maxLength":1000,"default":""});
            let line = json!({"type":"string","minLength":1,"maxLength":200});
            let styles = json!({"type":"array","maxItems":16,"items":line});
            let section = json!({
                "type":"object","additionalProperties":false,"required":["name","duration_ms"],
                "properties":{
                    "name":{"type":"string","minLength":1,"maxLength":100},
                    "duration_ms":{"type":"integer","minimum":3000,"maximum":120000},
                    "lyrics":{"type":"array","maxItems":30,"items":line},
                    "styles":styles,"avoid_styles":styles
                }
            });
            fields["composition"] = json!({
                "type":["object","null"],"default":null,"required":["sections"],"additionalProperties":false,
                "properties":{
                    "sections":{"type":"array","minItems":1,"maxItems":30,"items":section},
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
            if key.trim() == key
                && !key.chars().any(char::is_control)
                && (1..=255).contains(&key.chars().count()) =>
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
        .take(500)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(operation: Operation, args: Value) -> Result<Request, InferenceError> {
        Request::new(
            Op::Generation(operation),
            args,
            [0; 32],
            uuid::Uuid::new_v4(),
        )
    }

    #[test]
    fn multimedia_generation_binds_specialist_managed_files_and_principal() {
        use Operation::*;
        for (operation, name, options) in [
            (
                SoundGenerate,
                "sound_generate",
                json!({"loop":true,"duration":2}),
            ),
            (
                MusicGenerate,
                "music_generate",
                json!({"composition":{"sections":[{"name":"intro","duration_ms":3000}]}}),
            ),
            (
                VideoGenerate,
                "video_generate",
                json!({"resolution":"720p","aspect_ratio":"16:9"}),
            ),
        ] {
            let mut args = options;
            args["prompt"] = json!("Synthetic storm");
            args["destination"] = json!("file://");
            args["invocation_key"] = json!("private-retry-key");
            let change = request(operation, args.clone()).unwrap();
            assert_eq!(change.op.tool().name, name);
            let declared = caps::for_configuration("multimedia", false)
                .find(|tool| tool.name == name)
                .expect("multimedia policy");
            assert!(!declared.conversation);
            assert_eq!(
                declared.capability().default,
                crate::app::connection::capabilities::State::Ask
            );
            let (spec, key) = change.generation().unwrap();
            assert_eq!(spec.operation, operation);
            assert_eq!(spec.model, "configured");
            assert_eq!(key.as_deref(), Some("private-retry-key"));
            assert!(!change.preview().contains("private-retry-key"));
            assert!(change.for_work(uuid::Uuid::new_v4()).generation().is_err());
            for (field, value) in [
                ("destination", "file:///subdirectory"),
                ("first_frame_uri", "file:///frame.png"),
                ("invocation_key", "  "),
                ("model", "external"),
                ("operation", "image_read"),
                ("prompt", "   "),
            ] {
                let mut invalid = args.clone();
                invalid[field] = json!(value);
                assert!(request(operation, invalid).is_err());
            }
        }
        assert!(
            request(
                VideoGenerate,
                json!({"prompt":"storm","destination":"file://","loop":true})
            )
            .is_err()
        );
        assert!(
            request(
                MusicGenerate,
                json!({"prompt":"storm","destination":"file://","composition":{
            "sections":[{"name":"bad[title]","duration_ms":3000}]}})
            )
            .is_err()
        );
    }
}
