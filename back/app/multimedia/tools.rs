//! Text-only media generation for a visible MCP principal. Provider, runtime
//! and managed destination are fixed by the admission contract.
use crate::app::multimedia::contracts::{Operation, Request as MediaRequest};

use serde_json::{Value, json};

pub(crate) fn schema(operation: Operation) -> Value {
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

pub(crate) fn decode(
    operation: Operation,
    args: &Value,
) -> Option<(MediaRequest, Option<String>)> {
    let mut fields = args.as_object()?.clone();
    if fields
        .remove("destination")
        .as_ref()
        .and_then(Value::as_str)
        != Some("file://")
    {
        return None;
    }
    let invocation = match fields.remove("invocation_key") {
        None | Some(Value::Null) => None,
        Some(Value::String(key))
            if !key.trim().is_empty() && !key.contains('\0') =>
        {
            Some(key)
        }
        _ => return None,
    };
    fields.insert("model".into(), json!("configured"));
    fields.insert("operation".into(), json!(operation));
    let request: MediaRequest =
        serde_json::from_value(Value::Object(fields)).ok()?;
    if !request.valid() {
        return None;
    }
    Some((request, invocation))
}

pub(crate) fn preview(name: &str, args: &Value) -> String {
    let mut fields = args.clone();
    if let Some(fields) = fields.as_object_mut() {
        fields.remove("invocation_key");
    }
    format!("{name} → file:// · {fields}")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}


pub(crate) fn multimedia_get_run_schema() -> serde_json::Value {
    serde_json::json!({
        "type":"object",
        "properties":{"run_id":{"type":"string","format":"uuid"}},
        "required":["run_id"],
        "additionalProperties":false
    })
}


pub(crate) const MUSIC_GENERATE: &str = "music_generate";
pub(crate) const MUSIC_GENERATE_DESCRIPTION: &str = "Compose music in file:// with the configured specialist. For a composition plan, give global direction in prompt and section timings in milliseconds. Poll multimedia_get_run for the files. Reuse invocation_key only to retry the same invocation.";

pub(crate) const SOUND_GENERATE: &str = "sound_generate";
pub(crate) const SOUND_GENERATE_DESCRIPTION: &str = "Generate sound effects or ambient audio in file://. Poll multimedia_get_run for the resulting files. Reuse invocation_key only to retry the same invocation.";

pub(crate) const MULTIMEDIA_GET_RUN: &str = "multimedia_get_run";
pub(crate) const MULTIMEDIA_GET_RUN_DESCRIPTION: &str = "Read a media generation's progress and final file URIs using its run_id. Generation advances in the background.";

pub(crate) const AUDIO_TRANSCRIBE: &str = "audio_transcribe";
pub(crate) const AUDIO_TRANSCRIBE_DESCRIPTION: &str = "Transcribe a readable audio or video file to a private text file. Use destination file://. Omit minutes for the whole recording or specify a prefix in minutes. Returns the transcript URI.";

pub(crate) const AUDIO_LISTEN: &str = "audio_listen";
pub(crate) const AUDIO_LISTEN_DESCRIPTION: &str = "Analyze sounds and music in a readable recording.";

pub(crate) const VIDEO_READ: &str = "video_read";
pub(crate) const VIDEO_READ_DESCRIPTION: &str = "Analyze a readable video. Supply an optional readable subtitle file as subtitles_uri. Check transcript status for unavailable speech.";
