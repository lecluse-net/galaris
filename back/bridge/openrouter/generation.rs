use crate::app::multimedia::{
    contracts::{
        Artifact, ArtifactSource, ExchangeError, MediaType,
        Observation, Operation, Request,
    },
    provider::{Transport, cost},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub(crate) async fn submit(
    transport: &Transport,
    input: &Request,
) -> Result<Observation, ExchangeError> {
    if input.operation != Operation::MusicGenerate || input.composition.is_some() {
        return Err(ExchangeError::InvalidRequest);
    }
    // Duration is an instruction in the prompt, never a transport field.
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
    })),false,"text/event-stream").await?;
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
    if encoded.is_empty() {
        return Err(ExchangeError::InvalidOutput);
    }
    let audio = STANDARD
        .decode(encoded)
        .map_err(|_| ExchangeError::InvalidOutput)?;
    // An interrupted stream can still contain the entire WAV. A partial
    // RIFF frame without a terminal marker remains ambiguous.
    if !done {
        let size = audio
            .get(4..8)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes);
        if !size.is_some_and(|n| u64::from(n) + 8 == audio.len() as u64) {
            return Err(ExchangeError::InvalidOutput);
        }
    }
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
