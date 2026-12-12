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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::multimedia::provider::Provider;
    use axum::{Json, Router, extract::OriginalUri, http::HeaderMap, routing::post};

    #[tokio::test]
    async fn elevenlabs_music_and_sounds_preserve_lyrics_duration_and_loop_contracts() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let (sent, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let handler = move |headers: HeaderMap,
                            OriginalUri(uri): OriginalUri,
                            Json(body): Json<Value>| async move {
            assert_eq!(headers["xi-api-key"], "synthetic-only");
            assert!(headers.get("authorization").is_none());
            sent.send((uri.path().to_string(), body)).unwrap();
            "ID3synthetic"
        };
        let router = Router::new()
            .route("/v1/sound-generation", post(handler.clone()))
            .route("/v1/music", post(handler));
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let transport = Transport::new(&base, "synthetic-only".into()).unwrap();
        let provider = Provider::from_code("elevenlabs").unwrap();
        let mut sound: Request=serde_json::from_value(json!({"operation":"sound_generate","model":"eleven_text_to_sound_v2","prompt":"Wind","duration":30,"loop":true})).unwrap();
        let result = provider.submit(&transport, &sound, "", &[]).await.unwrap();
        assert!(
            matches!(result,Observation::Complete{artifacts,..} if matches!(&artifacts[0].source,ArtifactSource::Content(bytes) if bytes==b"ID3synthetic"))
        );
        assert_eq!(
            requests.try_recv().unwrap(),
            (
                "/v1/sound-generation".to_string(),
                json!({"model_id":"eleven_text_to_sound_v2","text":"Wind","duration_seconds":30,"loop":true})
            )
        );
        sound.duration = Some(31);
        assert!(matches!(
            provider.submit(&transport, &sound, "", &[]).await,
            Err(ExchangeError::InvalidRequest)
        ));
        for model in ["music_v1", "music_v2", "music_v2_5"] {
            let mut input:Request=serde_json::from_value(json!({"operation":"music_generate","model":model,"prompt":"Theme","composition":{"styles":["jazz"],"sections":[{"name":"Verse","duration_ms":3000,"lyrics":["Hello"],"styles":["calm"]}]}})).unwrap();
            provider.submit(&transport, &input, "", &[]).await.unwrap();
            let (path, body) = requests.try_recv().unwrap();
            assert_eq!(path, "/v1/music");
            assert_eq!(body["model_id"], model);
            let plan = &body["composition_plan"];
            if model == "music_v1" {
                assert_eq!(plan["positive_global_styles"], json!(["Theme", "jazz"]));
                assert_eq!(plan["sections"][0]["lines"], json!(["Hello"]));
            } else {
                assert_eq!(
                    plan["chunks"][0]["positive_styles"],
                    json!(["Theme", "jazz", "calm"])
                );
                assert_eq!(plan["chunks"][0]["text"], "[Verse]\nHello");
            }
            input.duration = Some(12);
            assert!(matches!(
                provider.submit(&transport, &input, "", &[]).await,
                Err(ExchangeError::InvalidRequest)
            ));
            input.composition = None;
            input.instrumental = true;
            provider.submit(&transport, &input, "", &[]).await.unwrap();
            assert_eq!(
                requests.try_recv().unwrap().1,
                json!({"model_id":model,"prompt":"Theme","force_instrumental":true,"music_length_ms":12000})
            );
        }
        assert!(requests.try_recv().is_err());
        service.abort();
    }
}
