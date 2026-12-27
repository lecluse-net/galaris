//! Resolve only live audio mappings on the pinned Hugging Face origins.
use serde_json::Value;
use url::Url;

use crate::app::{harness::contracts::InferenceError, llm::provider_resources};

pub(crate) struct AudioRoute {
    pub endpoint: Url,
    pub model: String,
    pub native: bool,
}

fn unavailable() -> InferenceError {
    InferenceError::Unavailable("Hugging Face has no live route for this audio model.")
}

pub(crate) async fn audio_route(
    client: &reqwest::Client,
    key: &str,
    model: &str,
    task: &str,
) -> Result<AudioRoute, InferenceError> {
    if key.is_empty() {
        return Err(InferenceError::Unavailable(
            "A Hugging Face inference token is required.",
        ));
    }
    let (name, selected) = model
        .split_once(':')
        .map_or((model, None), |(name, service)| (name, Some(service)));
    let (owner, short) = super::hub_model(name).ok_or_else(unavailable)?;
    if selected.is_some_and(|provider| !matches!(provider, "hf-inference" | "deepinfra")) {
        return Err(unavailable());
    }
    let mut hub = Url::parse("https://huggingface.co/api/models/").expect("pinned URL");
    hub.path_segments_mut()
        .expect("pinned URL")
        .pop_if_empty()
        .extend([owner, short]);
    hub.query_pairs_mut()
        .append_pair("expand", "inferenceProviderMapping");
    let request = crate::core::http::control_request(client.get(hub).bearer_auth(key), 20);
    let data = provider_resources::request_json(request)
        .await
        .map_err(|_| unavailable())?;
    from_mapping(
        &data["inferenceProviderMapping"],
        owner,
        short,
        selected,
        task,
    )
}

fn from_mapping(
    mappings: &Value,
    owner: &str,
    short: &str,
    selected: Option<&str>,
    task: &str,
) -> Result<AudioRoute, InferenceError> {
    let mut origin = Url::parse("https://router.huggingface.co/").expect("pinned URL");
    for provider in ["hf-inference", "deepinfra"] {
        if selected.is_some_and(|selected| selected != provider)
            || (task == "text-to-speech" && provider != "deepinfra")
        {
            continue;
        }
        let matches = |row: &Value| {
            row["status"] == "live"
                && row["task"] == task
                && row["providerId"].as_str().is_some_and(|id| !id.is_empty())
        };
        let row = if let Some(row) = mappings.get(provider).filter(|row| matches(row)) {
            Some(row)
        } else {
            mappings
                .as_array()
                .into_iter()
                .flatten()
                .find(|row| row["provider"] == provider && matches(row))
        };
        if let Some(row) = row {
            let native = provider == "hf-inference";
            if native {
                origin
                    .path_segments_mut()
                    .expect("pinned URL")
                    .pop_if_empty()
                    .extend(["hf-inference", "models", owner, short]);
            } else {
                let action = if task == "text-to-speech" {
                    "speech"
                } else {
                    "transcriptions"
                };
                origin
                    .path_segments_mut()
                    .expect("pinned URL")
                    .pop_if_empty()
                    .extend(["deepinfra", "v1", "openai", "audio", action]);
            }
            return Ok(AudioRoute {
                endpoint: origin,
                model: if native {
                    match selected {
                        Some(id) => format!("{owner}/{short}:{id}"),
                        None => format!("{owner}/{short}"),
                    }
                } else {
                    row["providerId"]
                        .as_str()
                        .expect("validated mapping")
                        .to_owned()
                },
                native,
            });
        }
    }
    Err(unavailable())
}

#[test]
fn hub_ids_are_data_and_cannot_override_the_audio_router() {
    use serde_json::json;
    let task = "automatic-speech-recognition";
    let id = format!("https://outside.invalid/{}\na", "é".repeat(301));
    let mappings = json!({
        "hf-inference": {"task":task,"providerId":"native","status":"offline"},
        "deepinfra": {"task":task,"providerId":id,"status":"live"},
    });
    let route = from_mapping(&mappings, "example", "modèle", None, task).unwrap();
    assert_eq!(route.model, id);
    assert_eq!(
        route.endpoint.as_str(),
        "https://router.huggingface.co/deepinfra/v1/openai/audio/transcriptions"
    );
    assert!(from_mapping(&mappings, "example", "model", Some("hf-inference"), task).is_err());
    assert!(from_mapping(&mappings, "example", "model", None, "text-to-speech").is_err());
    let native = json!([{"provider":"hf-inference","task":task,"providerId":id,"status":"live"}]);
    let route = from_mapping(&native, "example", "modèle", None, task).unwrap();
    assert!(route.native);
    assert_eq!(route.model, "example/modèle");
    assert_eq!(
        route.endpoint.as_str(),
        "https://router.huggingface.co/hf-inference/models/example/mod%C3%A8le"
    );
    let explicit = from_mapping(&native, "example", "modèle", Some("hf-inference"), task).unwrap();
    assert_eq!(explicit.model, "example/modèle:hf-inference");
    assert_eq!(explicit.endpoint, route.endpoint);
    for bad in ["../other", "team/../other", "foo/", "org/name\n"] {
        assert!(super::hub_model(bad).is_none());
    }
}
