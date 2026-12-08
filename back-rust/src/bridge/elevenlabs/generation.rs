use crate::app::multimedia::{
    contracts::{
        Artifact, ArtifactSource, Composition, ExchangeError, MAX_OUTPUT_BYTES, MediaType,
        Observation, Operation, Request,
    },
    provider::Transport,
};
use serde_json::{Value, json};

pub(crate) async fn submit(
    transport: &Transport,
    input: &Request,
) -> Result<Observation, ExchangeError> {
    let mut wire = json!({"model_id":input.model});
    let path = match input.operation {
        Operation::SoundGenerate
            if input.model == "eleven_text_to_sound_v2"
                && input.composition.is_none()
                && input.lyrics.is_none()
                && input.duration.is_none_or(|n| n <= 30) =>
        {
            wire["text"] = json!(input.prompt);
            wire["loop"] = json!(input.repeat_sound);
            if let Some(duration) = input.duration {
                wire["duration_seconds"] = json!(duration);
            }
            "sound-generation"
        }
        Operation::MusicGenerate
            if matches!(input.model.as_str(), "music_v1" | "music_v2" | "music_v2_5") =>
        {
            if let Some(plan) = &input.composition {
                if input.lyrics.is_some()
                    || !input.style.is_empty()
                    || !input.title.is_empty()
                    || input.instrumental
                    || input.duration.is_some()
                    || input.prompt.chars().count() > 200
                    || plan
                        .sections
                        .iter()
                        .map(|section| section.duration_ms)
                        .sum::<u32>()
                        > 600_000
                {
                    return Err(ExchangeError::InvalidRequest);
                }
                wire["composition_plan"] = composition(&input.model, &input.prompt, plan);
            } else {
                let prompt = [input.prompt.as_str(), input.style.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if prompt.chars().count() > 4100
                    || input.lyrics.is_some()
                    || input.duration.is_some_and(|n| n < 3)
                {
                    return Err(ExchangeError::InvalidRequest);
                }
                wire["prompt"] = json!(prompt);
                wire["force_instrumental"] = json!(input.instrumental);
                if let Some(duration) = input.duration {
                    wire["music_length_ms"] = json!(duration * 1000);
                }
            }
            "music"
        }
        _ => return Err(ExchangeError::InvalidRequest),
    };
    let bytes = transport
        .binary(
            &[path],
            &[],
            Some(wire),
            true,
            "audio/mpeg",
            MAX_OUTPUT_BYTES,
        )
        .await?;
    if !MediaType::Mp3.valid(&bytes) {
        return Err(ExchangeError::InvalidOutput);
    }
    Ok(Observation::Complete {
        external_id: None,
        cost: None,
        artifacts: vec![Artifact {
            external_id: "0".into(),
            media_type: MediaType::Mp3,
            source: ArtifactSource::Content(bytes),
        }],
    })
}

fn composition(model: &str, prompt: &str, plan: &Composition) -> Value {
    let styles = std::iter::once(prompt)
        .chain(plan.styles.iter().map(String::as_str))
        .collect::<Vec<_>>();
    if model == "music_v1" {
        return json!({"positive_global_styles":styles,"negative_global_styles":plan.avoid_styles,
            "sections":plan.sections.iter().map(|section|json!({
                "section_name":section.name,"duration_ms":section.duration_ms,"lines":section.lyrics,
                "positive_local_styles":section.styles,"negative_local_styles":section.avoid_styles,
            })).collect::<Vec<_>>()});
    }
    json!({"chunks":plan.sections.iter().map(|section|json!({
        "text":std::iter::once(format!("[{}]",section.name)).chain(section.lyrics.iter().cloned()).collect::<Vec<_>>().join("\n"),
        "duration_ms":section.duration_ms,
        "positive_styles":styles.iter().copied().chain(section.styles.iter().map(String::as_str)).collect::<Vec<_>>(),
        "negative_styles":plan.avoid_styles.iter().chain(&section.avoid_styles).collect::<Vec<_>>(),
    })).collect::<Vec<_>>()})
}
