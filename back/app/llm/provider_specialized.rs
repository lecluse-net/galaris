use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::{
    provider_admin::{self, CODEX, Provider},
    provider_resources::{
        self, DISCOVERY_TIMEOUT, add_capability, client, number, read_json, request_json, resource,
        upstream,
    },
};
use crate::{
    bridge,
    core::http::{ApiError, AppState},
};

pub(super) fn has_quota(code: &str) -> bool {
    matches!(
        code,
        CODEX | "openrouter" | "mammouth" | "deepseek" | "elevenlabs" | "sunoapi"
    )
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn texts(value: &Value) -> String {
    array(value)
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn present(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn voice(id: &str, name: &str, description: String, source: &str) -> Value {
    let mut model = resource(&format!("voice:{id}"), name, "voice", source);
    if !description.is_empty() {
        model["description"] = json!(description);
    }
    model
}

pub(super) async fn resources(
    p: &Provider,
    key: Option<&str>,
    capability: &str,
    refresh: bool,
) -> Result<Vec<Value>, ApiError> {
    match (p.legacy_profile().map(|p| p.code), capability) {
        (Some("byteplus"), "video_generation") => Ok(static_models(&[
            "dreamina-seedance-2-0-260128",
            "dreamina-seedance-2-0-fast-260128",
            "dreamina-seedance-2-0-mini-260615",
            "dreamina-seedance-2-5-260628",
        ])),
        (Some("sunoapi"), "music_generation" | "sound_generation") => {
            let sound = capability == "sound_generation";
            let ids: &[&str] = if sound {
                &["sound:V5"]
            } else {
                &["V4", "V4_5", "V4_5PLUS", "V4_5ALL", "V5", "V5_5"]
            };
            Ok(ids
                .iter()
                .map(|id| {
                    resource(
                        id,
                        &format!("SunoAPI.org {id}"),
                        if sound { "service" } else { "model" },
                        "provider-catalog",
                    )
                })
                .collect())
        }
        (Some("elevenlabs"), "music_generation") => {
            Ok(static_models(&["music_v1", "music_v2", "music_v2_5"]))
        }
        (Some("elevenlabs"), "sound_generation") => Ok(static_models(&["eleven_text_to_sound_v2"])),
        (Some("elevenlabs"), "transcription") => Ok([
            (
                "scribe_v2",
                "Scribe v2",
                "Transcription multilingue avec diarisation.",
            ),
            (
                "scribe_v2_realtime",
                "Scribe v2 Realtime",
                "Transcription temps réel à faible latence.",
            ),
        ]
        .into_iter()
        .map(|(id, name, description)| {
            let mut item = resource(id, name, "model", "provider-catalog");
            item["description"] = json!(description);
            item
        })
        .collect()),
        (Some("elevenlabs"), "speech") => elevenlabs(p, key).await,
        (Some("azure-speech"), "speech") => {
            let Some(key) = key else {
                static PUBLIC: PublicVoices = PublicVoices::new();
                return azure_public_voices(&PUBLIC, bridge::azure_speech::PUBLIC_VOICES, refresh).await;
            };
            let endpoint = bridge::azure_speech::endpoint(
                bridge::azure_speech::PROVIDER_PROFILE.base_url,
                &p.configuration,
            )
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "A valid Azure Speech region is required",
                )
            })?;
            azure_voices(&endpoint, key).await
        }
        (Some("google-cloud-tts"), "speech") => {
            let Some(key) = key else {
                return google_public_voices(refresh).await;
            };
            let mut url = provider_resources::safe_endpoint(&format!(
                "{}/voices",
                p.base_url.trim_end_matches('/')
            ))?;
            url.query_pairs_mut().append_pair("key", key);
            let response = request_json(client()?.get(url).timeout(DISCOVERY_TIMEOUT)).await?;
            Ok(array(&response["voices"])
                .iter()
                .filter_map(|row| {
                    let id = present(&row["name"])?;
                    Some(voice(id, id, texts(&row["languageCodes"]), "provider"))
                })
                .collect())
        }
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "No catalog for this provider capability",
        )),
    }
}

fn static_models(ids: &[&str]) -> Vec<Value> {
    ids.iter()
        .map(|id| resource(id, id, "model", "provider-catalog"))
        .collect()
}

async fn elevenlabs(p: &Provider, key: Option<&str>) -> Result<Vec<Value>, ApiError> {
    let client = client()?;
    let base = p.base_url.trim_end_matches('/');
    let req = |url: reqwest::Url| {
        let request = client
            .get(url)
            .header("Content-Type", "application/json")
            .timeout(DISCOVERY_TIMEOUT);
        if let Some(key) = key {
            request.header("xi-api-key", key)
        } else {
            request
        }
    };
    let models = request_json(req(provider_resources::safe_endpoint(&format!(
        "{base}/models"
    ))?))
    .await?;
    let mut data = array(&models).iter().filter_map(|row| {
        let id = present(&row["model_id"]).filter(|_| row["can_do_text_to_speech"] == true)?;
        let mut model = resource(id, present(&row["name"]).unwrap_or(id), "model", "provider");
        model["description"] = row["description"].clone();
        model["pricing"] = json!({
            "unit":"character","character_multiplier":row["model_rates"]["character_cost_multiplier"],
            "discount_multiplier":row["model_rates"]["cost_discount_multiplier"],
        });
        Some(model)
    }).collect::<Vec<_>>();
    let voices_url = provider_resources::safe_endpoint(&format!(
        "{}/v2/voices",
        base.strip_suffix("/v1").unwrap_or(base)
    ))?;
    let mut next = None::<String>;
    let mut tokens = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for _ in 0..100 {
        let mut url = voices_url.clone();
        url.query_pairs_mut()
            .extend_pairs([("page_size", "100"), ("include_total_count", "false")]);
        if let Some(token) = next.as_deref() {
            url.query_pairs_mut().append_pair("next_page_token", token);
        }
        let page = request_json(req(url)).await?;
        for row in array(&page["voices"]) {
            let Some(id) = present(&row["voice_id"]).filter(|id| ids.insert((*id).to_owned()))
            else {
                continue;
            };
            let labels = row["labels"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, value)| {
                    let value = match value {
                        Value::String(text) => text.clone(),
                        Value::Bool(v) => {
                            if *v {
                                "True".into()
                            } else {
                                "False".into()
                            }
                        }
                        Value::Number(number) => number.to_string(),
                        _ => return None,
                    };
                    Some(format!("{name}: {value}"))
                })
                .collect::<Vec<_>>()
                .join(", ");
            let description = [
                present(&row["description"]),
                present(&row["category"]),
                (!labels.is_empty()).then_some(labels.as_str()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            data.push(voice(
                id,
                present(&row["name"]).unwrap_or(id),
                description,
                "provider",
            ));
        }
        next = present(&page["next_page_token"]).map(str::to_owned);
        if page["has_more"] != true
            || next
                .as_ref()
                .is_none_or(|token| !tokens.insert(token.clone()))
        {
            return Ok(data);
        }
    }
    Err(upstream("The voice catalog did not finish paginating"))
}

async fn azure_voices(base: &str, key: &str) -> Result<Vec<Value>, ApiError> {
    let response = request_json(
        client()?
            .get(format!("{base}/voices/list"))
            .header("Ocp-Apim-Subscription-Key", key)
            .timeout(DISCOVERY_TIMEOUT),
    )
    .await?;
    Ok(array(&response)
        .iter()
        .filter_map(|row| {
            let id = present(&row["ShortName"]).or_else(|| present(&row["Name"]))?;
            let name = present(&row["DisplayName"]).unwrap_or(id);
            let locale = present(&row["LocaleName"])
                .or_else(|| present(&row["Locale"]))
                .unwrap_or("");
            let styles = texts(&row["StyleList"]);
            let description = [locale, styles.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            Some(voice(id, name, description, "provider"))
        })
        .collect())
}

// One cache per fixed public endpoint. Region-specific and authenticated
// responses never enter these slots. A refresh also invalidates a prior hit
// if downloading the new catalogue fails or it exceeds the retention limit.
struct PublicVoices(tokio::sync::Mutex<Option<(std::time::Instant, std::sync::Arc<[String]>)>>);

impl PublicVoices {
    const fn new() -> Self {
        Self(tokio::sync::Mutex::const_new(None))
    }

    async fn names(
        &self,
        url: &str,
        refresh: bool,
        parse: fn(&str) -> BTreeSet<&str>,
    ) -> Result<std::sync::Arc<[String]>, ApiError> {
        let requested = std::time::Instant::now();
        let mut cache = self.0.lock().await;
        if let Some((at, names)) = cache.as_ref()
            && at.elapsed() < Duration::from_secs(6 * 3600)
            && (!refresh || *at >= requested)
        {
            return Ok(names.clone());
        }
        *cache = None;
        let html = public_voice_page(url).await?;
        let names = parse(&html);
        if names.len() > 100_000 {
            return Err(upstream("The public voice catalog is too large"));
        }
        let names: std::sync::Arc<[String]> = names.into_iter().map(str::to_owned).collect();
        let bytes = names.iter().fold(std::mem::size_of_val(names.as_ref()), |sum, name| {
            sum.saturating_add(name.capacity())
        });
        if !names.is_empty() && names.len() <= 8_192 && bytes <= 512 * 1024 {
            *cache = Some((std::time::Instant::now(), names.clone()));
        }
        Ok(names)
    }
}

async fn azure_public_voices(
    cache: &PublicVoices,
    url: &str,
    refresh: bool,
) -> Result<Vec<Value>, ApiError> {
    let names = cache.names(url, refresh, bridge::azure_speech::public_voices).await?;
    Ok(names.iter().map(|name| {
        let locale = name.splitn(3, '-').take(2).collect::<Vec<_>>().join("-");
        voice(name, name, format!("Catalogue public · {locale}"), "public-catalog")
    }).collect())
}

async fn public_voice_page(url: &str) -> Result<String, ApiError> {
    let mut response = client()?
        .get(url)
        .header("Accept", "text/html")
        .timeout(DISCOVERY_TIMEOUT)
        .send()
        .await
        .map_err(|_| upstream("The public voice catalog is unavailable"))?;
    if !response.status().is_success() {
        return Err(upstream("The public voice catalog is unavailable"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| upstream("The public voice catalog is unavailable"))?
    {
        if chunk.len() > 8_000_000 - body.len() {
            return Err(upstream("The public voice catalog is too large"));
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| upstream("Invalid public voice catalog"))
}

async fn google_public_voices(refresh: bool) -> Result<Vec<Value>, ApiError> {
    static PUBLIC: PublicVoices = PublicVoices::new();
    let voices = PUBLIC.names(
        "https://docs.cloud.google.com/text-to-speech/docs/list-voices-and-types?hl=en",
        refresh,
        |text| text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | ':'))
            .filter(|id| google_voice_name(id))
            .collect(),
    ).await?;
    if voices.is_empty() {
        return Err(upstream(
            "The public voice catalog contains no recognized voice",
        ));
    }
    Ok(voices
        .iter()
        .map(|id| voice(id, id, String::new(), "provider-catalog"))
        .collect())
}

fn google_voice_name(id: &str) -> bool {
    let mut parts = id.splitn(3, '-');
    let (Some(lang), Some(country), Some(tail)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if !(2..=3).contains(&lang.len())
        || !lang.bytes().all(|c| c.is_ascii_lowercase())
        || country.len() != 2
        || !country.bytes().all(|c| c.is_ascii_uppercase())
    {
        return false;
    }
    {
        [
            "Chirp3-HD-",
            "Chirp-HD-",
            "Neural2-",
            "Standard-",
            "Studio-",
            "Wavenet-",
            "Polyglot-",
            "Journey-",
            "Casual-",
            "News-",
        ]
        .into_iter()
        .any(|prefix| {
            tail.strip_prefix(prefix).is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
            })
        })
    }
}

pub(super) async fn huggingface(
    key: Option<&str>,
    capability: &str,
) -> Result<Vec<Value>, ApiError> {
    const HUB: &str = "https://huggingface.co/api/models";
    let key = key.ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "A Hugging Face inference token is required",
        )
    })?;
    let tasks: &[&str] = match capability {
        "embedding" => &["feature-extraction", "sentence-similarity"],
        "transcription" => &["automatic-speech-recognition"],
        "speech" => &["text-to-speech"],
        "image_generation" => &["text-to-image"],
        _ => return Ok(Vec::new()),
    };
    let backends = match capability {
        "image_generation" => "hf-inference",
        "speech" => "deepinfra",
        _ => "hf-inference,deepinfra",
    };
    let client = client()?;
    let mut result = BTreeMap::new();
    for &task in tasks {
        let mut url = reqwest::Url::parse(HUB).expect("constant URL");
        url.query_pairs_mut().extend_pairs([
            ("inference_provider", backends),
            ("pipeline_tag", task),
            ("limit", "100"),
            ("expand", "inferenceProviderMapping"),
            ("expand", "tags"),
        ]);
        let mut visited = BTreeSet::new();
        loop {
            if visited.len() == 100 || !visited.insert(url.to_string()) {
                return Err(upstream(
                    "The Hugging Face catalog did not finish paginating",
                ));
            }
            let response = client
                .get(url.clone())
                .bearer_auth(key)
                .timeout(DISCOVERY_TIMEOUT)
                .send()
                .await
                .map_err(|_| upstream("Hugging Face model discovery failed"))?;
            if !response.status().is_success() {
                return Err(upstream("Hugging Face rejected model discovery"));
            }
            let next = response
                .headers()
                .get(reqwest::header::LINK)
                .and_then(|v| v.to_str().ok())
                .and_then(hf_next)
                .map(str::to_owned);
            let page = read_json(response).await?;
            for row in page
                .as_array()
                .ok_or_else(|| upstream("Invalid Hugging Face catalog"))?
            {
                let Some(id) = present(&row["id"]).filter(|id| valid_hub_id(id)) else {
                    continue;
                };
                let mapping = &row["inferenceProviderMapping"];
                let accepts = |name: &str, route: &Value| {
                    let Some(route_task) = route["task"].as_str() else {
                        return false;
                    };
                    if !backends.split(',').any(|allowed| name == allowed)
                        || route["status"] != "live"
                        || !tasks.contains(&route_task)
                        || present(&route["providerId"]).is_none()
                    {
                        return false;
                    }
                    route_task != "sentence-similarity"
                        || (name == "hf-inference"
                            && array(&row["tags"])
                                .iter()
                                .any(|tag| tag == "feature-extraction"))
                };
                if !mapping
                    .as_object()
                    .is_some_and(|items| items.iter().any(|(name, route)| accepts(name, route)))
                    && !array(mapping).iter().any(|route| {
                        route["provider"]
                            .as_str()
                            .is_some_and(|name| accepts(name, route))
                    })
                {
                    continue;
                }
                let mut model = resource(id, id, "model", "huggingface");
                model["status"] = json!("live");
                result.insert(id.to_owned(), model);
            }
            let Some(next) = next else {
                break;
            };
            let parsed = reqwest::Url::parse(&next)
                .map_err(|_| upstream("Invalid Hugging Face catalog continuation"))?;
            if parsed.scheme() != "https"
                || parsed.host_str() != Some("huggingface.co")
                || parsed.port().is_some()
                || parsed.path() != "/api/models"
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.fragment().is_some()
            {
                return Err(upstream("Invalid Hugging Face catalog continuation"));
            }
            url = parsed;
        }
    }
    Ok(result.into_values().collect())
}

fn hf_next(header: &str) -> Option<&str> {
    header.split(',').find_map(|part| {
        let (url, parameters) = part.trim().split_once('>')?;
        parameters
            .split(';')
            .map(str::trim)
            .any(|p| p == "rel=\"next\"" || p == "rel=next")
            .then(|| url.strip_prefix('<'))
            .flatten()
    })
}

fn valid_hub_id(id: &str) -> bool {
    let Some((owner, model)) = id.split_once('/') else {
        return false;
    };
    [owner, model].into_iter().all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    })
}

pub(super) async fn mammouth(base: &str, capability: &str) -> Result<Vec<Value>, ApiError> {
    let base = base.trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let client = client()?;
    let (models, details) = tokio::try_join!(
        request_json(
            client
                .get(format!("{root}/public/models"))
                .timeout(DISCOVERY_TIMEOUT)
        ),
        request_json(
            client
                .get(format!("{root}/public/model/info"))
                .timeout(DISCOVERY_TIMEOUT)
        ),
    )?;
    let detail: BTreeMap<_, _> = array(&details["data"])
        .iter()
        .filter_map(|row| Some((row["model_name"].as_str()?, &row["model_info"])))
        .collect();
    let mut ids = BTreeSet::new();
    let mut result = Vec::new();
    for row in array(&models["data"]) {
        let Some(id) = present(&row["id"]).filter(|id| ids.insert(*id)) else {
            continue;
        };
        let empty = Value::Null;
        let info = detail.get(id).copied().unwrap_or(&empty);
        let mode = info["mode"].as_str();
        if !matches!(
            mode,
            None | Some("chat" | "completion" | "embedding" | "image_generation")
        ) {
            continue;
        }
        let lower = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
        let kind = if mode == Some("embedding") || lower.starts_with("text-embedding-") {
            "embedding"
        } else if mode == Some("image_generation")
            || lower.starts_with("gpt-image-")
            || (lower.starts_with("gemini-") && lower.contains("-image"))
        {
            "image_generation"
        } else {
            "chat"
        };
        let mut model = resource(
            id,
            id,
            if id == "mammouth-recommended" {
                "preset"
            } else {
                "model"
            },
            "mammouth",
        );
        let modality = json!({
            "input_text":true,"output_text":kind=="chat","output_image":kind=="image_generation",
            "input_image":kind!="embedding" && info["supports_vision"]==true,
            "input_file":kind!="embedding" && info["supports_pdf_input"]==true,
            "input_audio":kind=="chat" && info["supports_audio_input"]==true,
            "input_video":kind=="chat" && info["supports_video_input"]==true,
            "output_file":false,"output_video":false,"output_audio":false,
        });
        add_capability(&mut model, kind);
        if kind == "chat" {
            for (field, cap) in [
                ("input_image", "vision"),
                ("input_audio", "audio_understanding"),
                ("input_video", "video_understanding"),
            ] {
                if modality[field] == true {
                    add_capability(&mut model, cap);
                }
            }
        }
        if !capability.is_empty()
            && !array(&model["service_capabilities"])
                .iter()
                .any(|v| v == capability)
        {
            continue;
        }
        model["known_modalities"] = json!(
            modality
                .as_object()
                .into_iter()
                .flat_map(serde_json::Map::keys)
                .collect::<Vec<_>>()
        );
        model["modalities"] = modality;
        model["context_length"] = json!(
            row["model_info"]["max_input_tokens"]
                .as_i64()
                .or_else(|| info["max_input_tokens"].as_i64())
                .filter(|n| *n > 0)
        );
        let mut prices = serde_json::Map::new();
        for (src, dst, units) in [
            ("input_cost_per_token", "input", 1_000_000.0),
            ("output_cost_per_token", "output", 1_000_000.0),
            ("cache_read_input_token_cost", "cached_input", 1_000_000.0),
            (
                "cache_creation_input_token_cost",
                "cache_write",
                1_000_000.0,
            ),
            ("input_cost_per_image", "input_cost_per_image", 1.0),
            ("output_cost_per_image", "output_cost_per_image", 1.0),
        ] {
            if let Some(rate) = number(&row["model_info"][src])
                .or_else(|| number(&info[src]))
                .filter(|n| *n >= 0.0 && (*n * units).is_finite())
            {
                prices.insert(dst.into(), json!(rate * units));
            }
        }
        model["pricing"] = Value::Object(prices);
        result.push(model);
    }
    Ok(result)
}

pub(super) async fn verify_mammouth(
    base: &str,
    key: Option<&str>,
    models: &[Value],
) -> Result<(), ApiError> {
    let key = key.ok_or_else(|| {
        ApiError::new(StatusCode::BAD_REQUEST, "A Mammouth credential is required")
    })?;
    let id = models
        .first()
        .and_then(|row| row["id"].as_str())
        .ok_or_else(|| upstream("Mammouth returned no matching model"))?;
    let mut url = provider_resources::safe_endpoint(base)?;
    let add_prefix = !url.path().trim_end_matches('/').ends_with("/v1");
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| upstream("Invalid Mammouth endpoint"))?;
        segments.pop_if_empty();
        if add_prefix {
            segments.push("v1");
        }
        segments.extend(["models", id]);
    }
    request_json(
        client()?
            .get(url)
            .bearer_auth(key)
            .timeout(DISCOVERY_TIMEOUT),
    )
    .await?;
    Ok(())
}

pub(super) async fn verify_openrouter(base: &str, key: Option<&str>) -> Result<(), ApiError> {
    let data = quota_payload(base, "key", key, false).await?;
    if data["data"]["is_management_key"] != false {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "OpenRouter requires an inference API key",
        ));
    }
    Ok(())
}

pub(super) async fn quota(state: &AppState, p: &Provider) -> Result<Value, ApiError> {
    let profile = p
        .legacy_profile()
        .filter(|p| has_quota(p.code))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "This provider does not publish quota information",
            )
        })?;
    if profile.code == CODEX {
        return bridge::openai::codex::catalog::quota(state, p.id, p.user_id).await;
    }
    let key = provider_admin::credential(state, p.api_key.as_deref())?;
    let management =
        if profile.code == "openrouter" && p.catalog_code.as_deref() == Some("openrouter") {
            provider_admin::credential(state, p.management_api_key.as_deref())?
        } else {
            None
        };
    let base = profile.base_url;
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let mut windows = Vec::new();
    let mut scope = "account";
    match profile.code {
        "openrouter" => {
            let use_management;
            let info;
            if management.is_some() {
                use_management = true;
                info = Value::Null;
            } else {
                info = quota_payload(base, "key", key.as_deref(), false).await?;
                use_management = info["data"]["is_management_key"] == true;
            }
            if use_management {
                let data = quota_payload(
                    base,
                    "credits",
                    management.as_deref().or(key.as_deref()),
                    false,
                )
                .await?;
                let balance = unsigned(&data["data"]["total_credits"])
                    .zip(unsigned(&data["data"]["total_usage"]))
                    .map(|(total, used)| total - used);
                windows.extend(amount("balance", "USD", None, None, balance, None));
            } else {
                windows.extend(amount(
                    "budget",
                    "USD",
                    None,
                    None,
                    number(&info["data"]["limit_remaining"]),
                    None,
                ));
                scope = "api_key";
            }
        }
        "mammouth" => {
            let data = quota_payload(root, "key/info", key.as_deref(), false).await?;
            let info = &data["info"];
            windows.extend(amount(
                "budget",
                "USD",
                unsigned(&info["spend"]),
                unsigned(&info["max_budget"]),
                None,
                reset(&info["budget_reset_at"]),
            ));
            scope = "api_key";
        }
        "deepseek" => {
            let base = p.base_url.trim_end_matches('/');
            let root = base.strip_suffix("/v1").unwrap_or(base);
            let data = quota_payload(root, "user/balance", key.as_deref(), false).await?;
            for row in array(&data["balance_infos"]) {
                if let Some(currency @ ("USD" | "CNY")) = row["currency"].as_str() {
                    windows.extend(amount(
                        "balance",
                        currency,
                        None,
                        None,
                        number(&row["total_balance"]),
                        None,
                    ));
                }
            }
        }
        "elevenlabs" => {
            let data = quota_payload(
                p.base_url.trim_end_matches('/'),
                "user/subscription",
                key.as_deref(),
                true,
            )
            .await?;
            windows.extend(amount(
                "credits",
                "credits",
                unsigned(&data["character_count"]),
                unsigned(&data["character_limit"]),
                None,
                reset(&data["next_character_count_reset_unix"]),
            ));
        }
        "sunoapi" => {
            let data = quota_payload(
                p.base_url.trim_end_matches('/'),
                "generate/credit",
                key.as_deref(),
                false,
            )
            .await?;
            if data["code"] != 200 {
                return Err(upstream("SunoAPI quota is unavailable"));
            }
            windows.extend(amount(
                "credits",
                "credits",
                None,
                None,
                unsigned(&data["data"]),
                None,
            ));
        }
        _ => unreachable!("checked quota support"),
    }
    Ok(json!({"windows":windows,"scope":scope,"checked_at":Utc::now()}))
}

async fn quota_payload(
    base: &str,
    path: &str,
    key: Option<&str>,
    xi: bool,
) -> Result<Value, ApiError> {
    let key = key.ok_or_else(|| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Provider quota requires a credential",
        )
    })?;
    let request = client()?
        .get(format!("{base}/{path}"))
        .timeout(Duration::from_secs(20));
    request_json(if xi {
        request.header("xi-api-key", key)
    } else {
        request.bearer_auth(key)
    })
    .await
}

fn unsigned(value: &Value) -> Option<f64> {
    number(value).filter(|n| *n >= 0.0)
}

fn reset(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(stamp) = value.as_str() {
        return DateTime::parse_from_rfc3339(stamp).ok().map(|t| t.to_utc());
    }
    value
        .as_i64()
        .filter(|n| *n > 0)
        .and_then(|stamp| DateTime::from_timestamp(stamp, 0))
}

fn amount(
    name: &str,
    unit: &str,
    used: Option<f64>,
    limit: Option<f64>,
    remaining: Option<f64>,
    at: Option<DateTime<Utc>>,
) -> Option<Value> {
    if used.is_none() && remaining.is_none() {
        return None;
    }
    let remaining = remaining.or_else(|| limit.zip(used).map(|(l, u)| l - u));
    let percent = used
        .zip(limit)
        .filter(|(_, l)| *l > 0.0)
        .map(|(u, l)| u / l * 100.0)
        .filter(|n| n.is_finite());
    Some(
        json!({"name":name,"unit":unit,"used":used,"limit":limit,"remaining":remaining,
        "used_percent":percent,"resets_at":at,"window_seconds":null}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, routing::get};

    #[tokio::test]
    async fn sunoapi_separates_music_and_sounds_and_reads_remaining_credits() {
        let mut provider = provider_admin::preview(&bridge::sunoapi::PROVIDER_PROFILE).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        provider.base_url = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let router = Router::new().route(
            "/api/v1/generate/credit",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer synthetic-key");
                Json(json!({"code":200,"data":"12.5"}))
            }),
        );
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let state = AppState {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused@127.0.0.1:1/unused")
                .unwrap(),
            secure_cookies: false,
            encryption: None,
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        assert!(quota(&state, &provider).await.is_err());
        provider.api_key = Some("synthetic-key".into());
        for (capability, kind, ids) in [
            (
                "music_generation",
                "model",
                &["V4", "V4_5", "V4_5PLUS", "V4_5ALL", "V5", "V5_5"][..],
            ),
            ("sound_generation", "service", &["sound:V5"][..]),
        ] {
            let rows = provider_resources::discover(&state, &provider, capability, false)
                .await
                .unwrap();
            assert_eq!(rows.len(), ids.len());
            for (row, id) in rows.iter().zip(ids) {
                assert_eq!(row["id"], *id);
                assert_eq!(row["resource_type"], kind);
                assert_eq!(row["metadata_source"], "provider-catalog");
            }
        }
        let result = quota(&state, &provider).await.unwrap();
        assert_eq!(result["windows"][0]["unit"], "credits");
        assert_eq!(result["windows"][0]["remaining"], 12.5);
        service.abort();
    }

    #[tokio::test]
    async fn elevenlabs_discovers_all_voices_models_and_signed_remaining_credit() {
        use axum::extract::Query;
        let mut provider = provider_admin::preview(&bridge::elevenlabs::PROVIDER_PROFILE).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        provider.base_url = format!("http://{}/v1/", listener.local_addr().unwrap());
        provider.api_key = Some("synthetic-key".into());
        let router=Router::new()
            .route("/v1/models",get(|headers:HeaderMap|async move{
                assert_eq!(headers["content-type"],"application/json");
                assert_eq!(headers["xi-api-key"],"synthetic-key");
                Json(json!([{"model_id":"fixture","can_do_text_to_speech":true,"model_rates":{"character_cost_multiplier":2}},{"model_id":"not-speech"}]))
            }))
            .route("/v2/voices",get(|headers:HeaderMap,Query(query):Query<BTreeMap<String,String>>|async move{
                assert_eq!(headers["xi-api-key"],"synthetic-key");
                assert_eq!(query["page_size"],"100");
                assert_eq!(query["include_total_count"],"false");
                let mut voices=vec![json!({"voice_id":"one","description":"Example","category":"generated","labels":{"age":"adult","text":true,"omit":[]}})];
                if let Some(page)=query.get("next_page_token"){
                    assert_eq!(page,"page 2");
                    voices.push(json!({"voice_id":"two","name":"Second"}));
                }
                Json(json!({"voices":voices,"has_more":true,"next_page_token":"page 2"}))
            }))
            .route("/v1/user/subscription",get(|headers:HeaderMap|async move{
                assert_eq!(headers["xi-api-key"],"synthetic-key");
                Json(json!({"character_count":12000,"character_limit":10000,"next_character_count_reset_unix":2000000000}))
            }));
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let state = AppState {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused@127.0.0.1:1/unused")
                .unwrap(),
            secure_cookies: false,
            encryption: None,
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        let rows = provider_resources::discover(&state, &provider, "speech", false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["pricing"]["character_multiplier"], 2);
        assert_eq!(
            rows[1]["description"],
            "Example · generated · age: adult, text: True"
        );
        assert_eq!(rows[2]["id"], "voice:two");
        for (capability, ids) in [
            ("transcription", &["scribe_v2", "scribe_v2_realtime"][..]),
            (
                "music_generation",
                &["music_v1", "music_v2", "music_v2_5"][..],
            ),
            ("sound_generation", &["eleven_text_to_sound_v2"][..]),
        ] {
            let rows = provider_resources::discover(&state, &provider, capability, false)
                .await
                .unwrap();
            assert_eq!(
                rows.iter()
                    .map(|row| row["id"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ids
            );
            if capability == "transcription" {
                assert!(rows.iter().all(|row| row["description"].is_string()));
            }
        }
        let result = quota(&state, &provider).await.unwrap();
        let credits = &result["windows"][0];
        assert_eq!(credits["unit"], "credits");
        assert_eq!(credits["remaining"], -2000.0);
        assert_eq!(credits["used_percent"], 120.0);
        assert_eq!(credits["resets_at"], "2033-05-18T03:33:20Z");
        service.abort();
    }

    #[tokio::test]
    async fn azure_public_and_regional_voice_descriptors_have_distinct_sources() {
        let profile = &bridge::azure_speech::PROVIDER_PROFILE;
        assert_eq!(profile.auth_type, "optional_api_key");
        assert_eq!(profile.capabilities, ["speech"]);
        let provider = provider_admin::preview(profile).unwrap();
        assert!(
            resources(&provider, Some("fixture"), "speech", false)
                .await
                .is_err()
        );
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counter = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router=Router::new()
            .route("/public",get(move |headers:HeaderMap| async move{
                assert_eq!(headers["accept"],"text/html");
                assert!(headers.get("ocp-apim-subscription-key").is_none());
                counter.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
                "fr-FR-AliceNeuralHD, fr-FR-AliceNeuralHD en-US-Noah:DragonHDLatestNeural de-DE-Lena:DragonHDOmniLatestNeural fake fr-FR-8VoiceNeural"
            }))
            .route("/voices/list",get(|headers:HeaderMap| async move{
                assert_eq!(headers["ocp-apim-subscription-key"],"fixture");
                Json(json!([{"ShortName":"fr-FR-AliceNeural","DisplayName":"Alice","LocaleName":"French","StyleList":["cheerful","calm"]},{"Name":"en-US-NoahNeural","Locale":"en-US"},{}]))
            }));
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let cache = PublicVoices::new();
        let url = format!("{base}/public");
        let (first, second) = tokio::join!(
            azure_public_voices(&cache, &url, false),
            azure_public_voices(&cache, &url, false),
        );
        let mut first = first.unwrap();
        first[0]["name"] = json!("changed");
        let second = second.unwrap();
        assert_eq!(second.len(), 3);
        assert_eq!(second[0]["name"], "de-DE-Lena:DragonHDOmniLatestNeural");
        assert_eq!(second[1]["description"], "Catalogue public · en-US");
        assert_eq!(second[2]["metadata_source"], "public-catalog");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(azure_public_voices(&cache, &url, true).await.unwrap(), second);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        let voices = azure_voices(&base, "fixture").await.unwrap();
        assert_eq!(voices.len(), 2);
        assert_eq!(voices[0]["id"], "voice:fr-FR-AliceNeural");
        assert_eq!(voices[0]["description"], "French · cheerful, calm");
        assert_eq!(voices[0]["name"], "Alice");
        assert_eq!(voices[1]["name"], "en-US-NoahNeural");
        assert_eq!(voices[1]["metadata_source"], "provider");
        assert_eq!(voices[1]["resource_type"], "voice");
        service.abort();
    }

    #[tokio::test]
    async fn deepseek_reads_signed_balances_and_chat_models_from_the_authorized_connection() {
        let profile = &bridge::deepseek::PROVIDER_PROFILE;
        let mut provider = provider_admin::preview(profile).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        provider.base_url = format!("http://{}/gateway/v1/", listener.local_addr().unwrap());
        let router = Router::new()
            .route(
                "/gateway/v1/models",
                get(|headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer synthetic-deepseek-key");
                    Json(json!({"data":[{"id":"deepseek-v4-pro"}]}))
                }),
            )
            .route(
                "/gateway/user/balance",
                get(|headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer synthetic-deepseek-key");
                    Json(json!({"balance_infos":[
                        {"currency":"USD","total_balance":"-0.25"},
                        {"currency":"EUR","total_balance":7},
                        {"currency":"CNY","total_balance":"NaN"},
                        {"currency":"CNY","total_balance":0}
                    ]}))
                }),
            );
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let state = AppState {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused@127.0.0.1:1/unused")
                .unwrap(),
            secure_cookies: false,
            encryption: None,
            shutdown: tokio_util::sync::CancellationToken::new(),
        };
        assert!(quota(&state, &provider).await.is_err());
        provider.api_key = Some("synthetic-deepseek-key".into());
        let models = provider_resources::discover_live(&state, &provider, "chat")
            .await
            .unwrap();
        assert_eq!(models[0]["id"], "deepseek-v4-pro");
        let value = quota(&state, &provider).await.unwrap();
        assert_eq!(value["scope"], "account");
        assert_eq!(value["windows"].as_array().unwrap().len(), 2);
        for (i, (unit, remaining)) in [("USD", -0.25), ("CNY", 0.0)].into_iter().enumerate() {
            let window = &value["windows"][i];
            assert_eq!(window["unit"], unit);
            assert_eq!(window["remaining"], remaining);
            assert!(window["limit"].is_null() && window["used_percent"].is_null());
        }
        assert!(!value.to_string().contains("synthetic-deepseek-key"));
        service.abort();
    }
}
