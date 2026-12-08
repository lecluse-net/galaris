use crate::app::multimedia::{
    contracts::{
        Artifact, ArtifactSource, ExchangeError, MAX_OUTPUT_BYTES, MAX_OUTPUTS, MediaType,
        Observation, Operation, Request,
    },
    provider::{Transport, cost, identifier},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub(crate) async fn submit(
    transport: &Transport,
    input: &Request,
) -> Result<Observation, ExchangeError> {
    if input.composition.is_some() {
        return Err(ExchangeError::InvalidRequest);
    }
    match input.operation {
        Operation::MusicGenerate => music(transport, input).await,
        Operation::VideoGenerate => {
            // A failed catalogue preflight cannot have submitted a generation.
            let table = transport.json(&["videos", "models"], &[], None).await?;
            let entry = table["data"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|row| row["id"] == input.model)
                .ok_or(ExchangeError::Rejected)?;
            let mut payload = json!({"model":input.model,"prompt":input.prompt});
            for (key, option, value) in [
                ("duration", "supported_durations", json!(input.duration)),
                (
                    "aspect_ratio",
                    "supported_aspect_ratios",
                    json!(input.aspect_ratio),
                ),
                (
                    "resolution",
                    "supported_resolutions",
                    json!(input.resolution),
                ),
            ] {
                if value.is_null() {
                    continue;
                }
                if entry[option]
                    .as_array()
                    .is_some_and(|values| !values.is_empty() && !values.contains(&value))
                {
                    return Err(ExchangeError::InvalidRequest);
                }
                payload[key] = value;
            }
            let wire = transport.json(&["videos"], &[], Some(payload)).await?;
            let external_id = identifier(&wire["id"])
                .ok_or(ExchangeError::UncertainSubmission)?
                .to_owned();
            Ok(Observation::Running { external_id })
        }
        _ => Err(ExchangeError::InvalidRequest),
    }
}

pub(crate) async fn poll(
    transport: &Transport,
    input: &Request,
    id: &str,
) -> Result<Observation, ExchangeError> {
    if input.operation != Operation::VideoGenerate {
        return Err(ExchangeError::InvalidRequest);
    }
    let wire = transport.json(&["videos", id], &[], None).await?;
    let cost = cost(&wire["usage"]["cost"]);
    Ok(match wire["status"].as_str() {
        Some("cancelled") => Observation::Cancelled { cost },
        Some("failed" | "expired") => Observation::Failed,
        Some("completed") => {
            let count = wire["unsigned_urls"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0)
                .max(1);
            if count > MAX_OUTPUTS {
                return Err(ExchangeError::InvalidOutput);
            }
            let mut artifacts = Vec::with_capacity(count);
            for index in 0..count {
                let index = index.to_string();
                let content = transport
                    .binary(
                        &["videos", id, "content"],
                        &[("index", &index)],
                        None,
                        false,
                        "video/mp4",
                        MAX_OUTPUT_BYTES,
                    )
                    .await?;
                if !MediaType::Mp4.valid(&content) {
                    return Err(ExchangeError::InvalidOutput);
                }
                artifacts.push(Artifact {
                    external_id: index,
                    media_type: MediaType::Mp4,
                    source: ArtifactSource::Content(content),
                });
            }
            Observation::Complete {
                external_id: Some(id.to_owned()),
                artifacts,
                cost,
            }
        }
        Some("queued" | "running" | "processing" | "in_progress" | "pending") => {
            Observation::Running {
                external_id: id.to_owned(),
            }
        }
        _ => Observation::Unknown,
    })
}

async fn music(transport: &Transport, input: &Request) -> Result<Observation, ExchangeError> {
    let maximum = match input.model.as_str() {
        "google/lyria-3-clip-preview" => 30,
        "google/lyria-3-pro-preview" => 180,
        _ => return Err(ExchangeError::InvalidRequest),
    };
    if input.duration.is_some_and(|n| n > maximum) {
        return Err(ExchangeError::InvalidRequest);
    }
    let mut instructions = vec![input.prompt.clone(), input.style.clone()];
    if input.instrumental {
        instructions.push("Create instrumental music without singing or speech.".into());
    } else if let Some(lyrics) = &input.lyrics {
        instructions.push(format!("Sing these lyrics:\n{lyrics}"));
    }
    if let Some(duration) = input.duration {
        instructions.push(format!("Target duration: {duration} seconds."));
    }
    let wire=transport.binary(&["chat","completions"],&[],Some(json!({
        "model":input.model,"stream":true,"modalities":["text","audio"],"audio":{"format":"wav"},
        "messages":[{"role":"user","content":instructions.join("\n")}],
    })),false,"text/event-stream",MAX_OUTPUT_BYTES*4/3+1_000_000).await?;
    let (content, cost) = music_result(&wire)?;
    Ok(Observation::Complete {
        external_id: None,
        cost,
        artifacts: vec![Artifact {
            external_id: "0".into(),
            media_type: MediaType::Wav,
            source: ArtifactSource::Content(content),
        }],
    })
}

fn music_result(wire: &[u8]) -> Result<(Vec<u8>, Option<f64>), ExchangeError> {
    let wire = std::str::from_utf8(wire).map_err(|_| ExchangeError::InvalidOutput)?;
    let mut encoded = String::new();
    let mut reported = None;
    let mut done = false;
    for line in wire.lines() {
        let Some(data) = line
            .strip_prefix("data:")
            .map(str::trim)
            .filter(|line| !line.is_empty())
        else {
            continue;
        };
        if data == "[DONE]" {
            done = true;
            break;
        }
        let data: Value = serde_json::from_str(data).map_err(|_| ExchangeError::InvalidOutput)?;
        if !data["error"].is_null() {
            return Err(ExchangeError::InvalidOutput);
        }
        if let Some(value) = cost(&data["usage"]["cost"]) {
            reported = Some(value);
        }
        if let Some(audio) = data["choices"][0]["delta"]["audio"]["data"].as_str() {
            encoded.push_str(audio);
        }
    }
    if !done || encoded.is_empty() {
        return Err(ExchangeError::InvalidOutput);
    }
    let audio = STANDARD
        .decode(encoded)
        .map_err(|_| ExchangeError::InvalidOutput)?;
    if !MediaType::Wav.valid(&audio) {
        return Err(ExchangeError::InvalidOutput);
    }
    Ok((audio, reported))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn music_requires_final_done_and_carries_only_provider_reported_cost() {
        let wire=b"data: {\"choices\":[{\"delta\":{\"audio\":{\"data\":\"UklGRgAAAABXQVZF\"}}}],\"usage\":{\"cost\":0.012}}\n";
        assert!(music_result(wire).is_err());
        let final_wire = [wire.as_slice(), b"data: [DONE]\n"].concat();
        let (audio, cost) = music_result(&final_wire).unwrap();
        assert_eq!(&audio[..4], b"RIFF");
        assert_eq!(cost, Some(0.012));
    }
}
