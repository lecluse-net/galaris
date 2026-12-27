use serde_json::{Value, json};
use url::Url;

use crate::app::multimedia::{
    contracts::{Artifact, ExchangeError, MAX_OUTPUTS, MediaType, Observation, Operation, Request},
    provider::{Transport, identifier, public_artifact},
};

pub(crate) fn model_supported(model: &str) -> bool {
    matches!(
        model,
        "V4" | "V4_5"
            | "V4_5PLUS"
            | "V4_5ALL"
            | "V5"
            | "V5_5"
            | "V6"
            | "V6_WILD"
            | "V6_MINI"
            | "V6_1"
            | "V6_1_WILD"
    )
}

pub(crate) async fn submit(
    transport: &Transport,
    input: &Request,
    callback: &str,
) -> Result<Observation, ExchangeError> {
    let callback = Url::parse(callback).map_err(|_| ExchangeError::InvalidRequest)?;
    if callback.scheme() != "https"
        || callback.host().is_none()
        || !callback.username().is_empty()
        || callback.password().is_some()
        || callback.fragment().is_some()
        || input.composition.is_some()
    {
        return Err(ExchangeError::InvalidRequest);
    }
    let mut wire =
        json!({"model":input.model.trim_start_matches("sound:"),"callBackUrl":callback.as_str()});
    let path: &[&str] = match input.operation {
        Operation::SoundGenerate
            if input
                .model
                .strip_prefix("sound:")
                .is_some_and(model_supported)
                && input.duration.is_none() =>
        {
            wire["prompt"] = json!(input.prompt);
            wire["soundLoop"] = json!(input.repeat_sound);
            &["generate", "sounds"]
        }
        Operation::MusicGenerate if model_supported(&input.model) => {
            let custom = input.lyrics.is_some()
                || !input.style.is_empty()
                || !input.title.is_empty()
                || input.duration.is_some();
            if (!custom && input.prompt.chars().count() > 3000)
                || input.duration.is_some_and(|n| !(10..=360).contains(&n))
            {
                return Err(ExchangeError::InvalidRequest);
            }
            wire["customMode"] = json!(custom);
            wire["instrumental"] = json!(input.instrumental);
            wire["prompt"] = if custom && !input.instrumental {
                json!(input.lyrics.as_ref().unwrap_or(&input.prompt))
            } else {
                json!(input.prompt)
            };
            if custom {
                if !input.style.is_empty() {
                    wire["style"] = json!(input.style);
                }
                if !input.title.is_empty() {
                    wire["title"] = json!(input.title);
                }
            }
            if let Some(duration) = input.duration {
                wire["duration"] = json!(duration);
            }
            &["generate"]
        }
        _ => return Err(ExchangeError::InvalidRequest),
    };
    let reply = transport.json(path, &[], Some(wire)).await?;
    status_code(&reply, true)?;
    let task = &reply["data"]["taskId"];
    let external_id = match task {
        Value::Number(number) => number.to_string(),
        _ => identifier(task)
            .ok_or(ExchangeError::UncertainSubmission)?
            .to_owned(),
    };
    Ok(Observation::Running { external_id })
}

pub(crate) async fn poll(transport: &Transport, id: &str) -> Result<Observation, ExchangeError> {
    let wire = transport
        .json(&["generate", "record-info"], &[("taskId", id)], None)
        .await?;
    status_code(&wire, false)?;
    let data = &wire["data"];
    Ok(match data["status"].as_str() {
        Some("CREATE_TASK_FAILED" | "GENERATE_AUDIO_FAILED" | "SENSITIVE_WORD_ERROR") => {
            Observation::Failed
        }
        Some("CALLBACK_EXCEPTION") => Observation::Unknown,
        Some("SUCCESS") => {
            let tracks = data["response"]["sunoData"]
                .as_array()
                .filter(|rows| (1..=MAX_OUTPUTS).contains(&rows.len()))
                .ok_or(ExchangeError::InvalidOutput)?;
            let artifacts = tracks
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    Ok(Artifact {
                        external_id: identifier(&item["id"])
                            .filter(|id| id.chars().count() <= 255)
                            .map(str::to_owned)
                            .unwrap_or_else(|| index.to_string()),
                        media_type: MediaType::Mp3,
                        source: public_artifact(
                            item.get("audioUrl")
                                .filter(|url| url.as_str().is_some_and(|s| !s.is_empty()))
                                .unwrap_or(&item["audio_url"]),
                        )?,
                    })
                })
                .collect::<Result<Vec<_>, ExchangeError>>()?;
            Observation::Complete {
                external_id: Some(id.to_owned()),
                artifacts,
                cost: None,
            }
        }
        _ => Observation::Running {
            external_id: id.to_owned(),
        },
    })
}

fn status_code(wire: &Value, post: bool) -> Result<(), ExchangeError> {
    match wire["code"].as_u64() {
        Some(200) => Ok(()),
        // A provider-level 429 rejects a new generation. During polling it
        // only limits the read and must not terminate an admitted task.
        Some(code)
            if (400..500).contains(&code)
                && !matches!(code, 408 | 455)
                && (post || code != 429) =>
        {
            Err(ExchangeError::Rejected)
        }
        _ => Err(if post {
            ExchangeError::UncertainSubmission
        } else {
            ExchangeError::Unavailable
        }),
    }
}
