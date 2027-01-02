//! Ordered inline media and text documents. No remote URL fetch, file reference resolution
//! or binary payload in the public request, model events or call archive.
use crate::app::inference::rig::{ModelDriver, Media};
use crate::core::authorize::ActorGrants as _;
use super::*;
use crate::{app::inference::rig::RigMedia, core::crypto::Encryption};
use base64::{Engine, engine::general_purpose::STANDARD};

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Inline {
    url: String,
    offset: usize,
    pdf: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text_name: Option<String>,
    #[serde(default)]
    user_turn: Option<usize>,
    #[serde(default)]
    tool_call: Option<String>,
    #[serde(default)]
    detail: Option<rig_core::message::ImageDetail>,
}

fn invalid_image() -> InferenceError {
    InferenceError::InvalidRequest(
        "Expected inline image, PDF or UTF-8 text in user content",
    )
}

fn decode(url: &str) -> Result<RigMedia, InferenceError> {
    let (mime, data) = url
        .strip_prefix("data:")
        .and_then(|v| v.split_once(";base64,"))
        .ok_or_else(invalid_image)?;
    let bytes = STANDARD.decode(data).map_err(|_| invalid_image())?;
    if mime == "application/pdf" {
        RigMedia::pdf(bytes)
    } else {
        RigMedia::new(mime, bytes)
    }
}

pub(super) fn take(raw: &mut Value) -> Result<Option<Vec<Inline>>, InferenceError> {
    take_parts(raw, "messages", "image_url")
}

pub(super) fn take_responses(raw: &mut Value) -> Result<Option<Vec<Inline>>, InferenceError> {
    take_parts(raw, "input", "input_image")
}

fn take_parts(
    raw: &mut Value,
    field: &str,
    kind: &str,
) -> Result<Option<Vec<Inline>>, InferenceError> {
    let Some(messages) = raw[field].as_array_mut() else {
        return Ok(None);
    };
    let file = if kind == "input_image" {
        "input_file"
    } else {
        "file"
    };
    let mut images = Vec::new();
    let mut users = 0;
    for message in messages {
        let user = message["role"] == "user" || message.is_string();
        users += usize::from(user);
        let tool_call = (message["role"] == "tool")
            .then(|| message["tool_call_id"].as_str().map(str::to_owned))
            .flatten();
        let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        let mut offset = 0;
        for part in parts.iter() {
            if part["type"] != kind && part["type"] != file {
                offset += part["text"].as_str().map_or(0, str::len);
                continue;
            }
            if !user && (tool_call.is_none() || part["type"] == file) {
                return Err(invalid_image());
            }
            let pdf = part["type"] == file;
            let source = if field == "messages" {
                &part[if pdf { "file" } else { "image_url" }]
            } else {
                part
            };
            let fields = source.as_object().ok_or_else(invalid_image)?;
            let key = if pdf {
                "file_data"
            } else if field == "messages" {
                "url"
            } else {
                "image_url"
            };
            let url = source[key].as_str().ok_or_else(invalid_image)?;
            let detail = if pdf {
                None
            } else {
                serde_json::from_value(source["detail"].clone()).map_err(|_| invalid_image())?
            };
            let text_name = if pdf && url.starts_with("data:text/plain;base64,") {
                let name = match fields.get("filename") {
                    Some(value) => value.as_str().ok_or_else(invalid_image)?,
                    None => "document.txt",
                };
                // A label in the quoted source, never a path or a storage key.
                Some(name.replace(['\n', '\r', '\0'], " "))
            } else {
                None
            };
            if text_name.is_none() && decode(url)?.has_pdf() != pdf {
                return Err(invalid_image());
            }
            images.push(Inline {
                url: url.to_owned(),
                offset,
                pdf,
                text_name,
                user_turn: users.checked_sub(1),
                tool_call: tool_call.clone(),
                detail,
            });
        }
        parts.retain(|part| part["type"] != kind && part["type"] != file);
    }
    Ok((!images.is_empty()).then_some(images))
}

pub(super) async fn admit(
    state: &AppState,
    requester: i32,
    actor: Option<&Actor>,
    headers: &HeaderMap,
    request: &InferenceRequest,
    driver: &crate::app::inference::rig::RigDriver,
    stored: &mut Value,
    inline: Option<Vec<Inline>>,
) -> Result<(Option<String>, Option<document::Coverage>), ApiError> {
    let Some(mut images) = inline else {
        return Ok((None, None));
    };
    let pdf = images
        .iter()
        .any(|part| part.pdf && part.text_name.is_none());
    let image = images.iter().any(|part| !part.pdf);
    let model = request.llm_id;
    if pdf && !driver.supports_client_pdf()
        || image && !driver.supports_client_image()
        || (pdf || image) && !sqlx::query_scalar::<_, bool>(
            "SELECT (NOT $2 OR input_file) AND (NOT $3 OR input_image) FROM public.llms WHERE id=$1 AND deleted_at IS NULL"
        ).bind(model).bind(pdf).bind(image).fetch_optional(&state.pool).await?.unwrap_or(false)
    {
        return Err(invalid("The selected model does not support this media input"));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let mut coverage: Option<document::Coverage> = None;
    if images.iter().any(|part| part.text_name.is_some()) {
        let context: i32 = sqlx::query_scalar(
            "SELECT coalesce(context_length, 0)
             FROM public.llms WHERE id=$1 AND input_text AND deleted_at IS NULL",
        )
        .bind(model)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| invalid("This model does not accept text"))?;
        stored["api_request"]["inline_text_context"] = json!(context);
        let envelope = stored["api_request"]["body"].to_string().len();
        let mut calls = Vec::new();
        for part in &mut images {
            let Some(name) = part.text_name.clone() else {
                continue;
            };
            let prompt = request.prompt.clone();
            let output = request.parameters.max_output_tokens;
            let data = std::mem::take(&mut part.url);
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let slot = SLOTS.acquire().await.map_err(|_| ApiError::internal())?;
        let scan = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let body = data
                .strip_prefix("data:text/plain;base64,")
                .ok_or_else(|| invalid("Invalid inline document"))?;
            let bytes = STANDARD
                .decode(body)
                .map_err(|_| invalid("Invalid document base64"))?;
            let text = String::from_utf8(bytes).map_err(|_| invalid("Expected UTF-8 text"))?;
            document::prepare(text, prompt, name, context.max(0) as usize, output, envelope)
        })
        .await
        .map_err(|_| ApiError::internal())??;
        let vectors = if let Some(actor) = actor
            && let Some(batch) = scan.inputs()
        {
            let result = match crate::app::inference::embedding_router::document_vectors(
                state, actor, headers, batch,
            )
            .await
            {
                Ok(vectors) => Some(vectors),
                // A missing model or upstream failure permits local ranking.
                // Cancellation, budget, authority and journal failures stop the request.
                Err(error)
                    if matches!(
                        error.status(),
                        StatusCode::UNPROCESSABLE_ENTITY | StatusCode::BAD_GATEWAY
                    ) =>
                {
                    None
                }
                Err(error) => return Err(error),
            };
            let mut tx = state.pool.begin().await?;
            actor
                .lock_grant(&mut tx, headers, &["LLM_API_ACCESS"])
                .await?;
            tx.commit().await?;
            result
        } else {
            None
        };
            let (text, info) = scan.render(vectors)?;
            part.url = text;
            part.pdf = false;
            if let Some(call) = info.embedding_call {
                calls.push(call);
            }
            if let Some(total) = coverage.as_mut() {
                total.pages += info.pages;
                if let Some(n) = info.passages {
                    *total.passages.get_or_insert(0) += n;
                }
                total.embedding_call = total.embedding_call.or(info.embedding_call);
            } else {
                coverage = Some(info);
            }
        }
        if let Some(call) = calls.first() {
            stored["api_request"]["document_embedding_call"] = json!(call);
        }
        if calls.len() > 1 {
            stored["api_request"]["document_embedding_calls"] = json!(calls);
        }
    }
    if image {
        stored["api_request"]["inline_image"] = json!(true);
    }
    if pdf {
        stored["api_request"]["inline_pdf"] = json!(true);
    }
    let data = serde_json::to_string(&images).map_err(|_| ApiError::internal())?;
    let payload = format!("chat-image-v3:{requester}:{model}:{data}");
    Ok((Some(key.encrypt(&payload)), coverage))
}

pub(crate) fn open(
    sealed: &str,
    requester: Option<i32>,
    model: i32,
    key: Option<&Encryption>,
) -> Result<RigMedia, InferenceError> {
    let requester = requester.ok_or(InferenceError::Forbidden)?;
    let value = key
        .ok_or(InferenceError::Storage)?
        .decrypt(sealed)
        .map_err(|_| InferenceError::Forbidden)?;
    if let Some(data) = value.strip_prefix(&format!("chat-text-v1:{requester}:{model}:")) {
        let (offset, text) = data.split_once(':').ok_or(InferenceError::Forbidden)?;
        return Ok(RigMedia::quoted(text.to_owned())
            .at_offset(offset.parse().map_err(|_| InferenceError::Forbidden)?));
    }
    if let Some(data) = value.strip_prefix(&format!("chat-image-v3:{requester}:{model}:")) {
        let parts: Vec<Inline> =
            serde_json::from_str(data).map_err(|_| InferenceError::Forbidden)?;
        let mut result: Option<RigMedia> = None;
        for part in parts {
            let media = if part.text_name.is_some() {
                RigMedia::quoted(part.url)
            } else {
                decode(&part.url)?
            }
            .at_offset(part.offset)
            .for_turn(part.user_turn, part.tool_call, part.detail);
            if media.has_pdf() != part.pdf {
                return Err(InferenceError::Forbidden);
            }
            if let Some(first) = result.as_mut() {
                first.append(media)
            } else {
                result = Some(media)
            }
        }
        return result.ok_or(InferenceError::Forbidden);
    }
    if let Some(positioned) = value.strip_prefix(&format!("chat-image-v2:{requester}:{model}:")) {
        let (offset, url) = positioned
            .split_once(':')
            .ok_or(InferenceError::Forbidden)?;
        return Ok(decode(url)?.at_offset(offset.parse().map_err(|_| InferenceError::Forbidden)?));
    }
    decode(
        value
            .strip_prefix(&format!("chat-image-v1:{requester}:{model}:"))
            .ok_or(InferenceError::Forbidden)?,
    )
}
