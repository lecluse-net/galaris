//! Ordered inline media and text documents. No remote URL fetch, file reference resolution
//! or binary payload in the public request, model events or call archive.
use super::*;
use crate::{app::llm::rig::RigMedia, core::params::crypto::Encryption};
use base64::{Engine, engine::general_purpose::STANDARD};

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Inline {
    url: String,
    offset: usize,
    pdf: bool,
    #[serde(skip)]
    text_name: Option<String>,
}

fn invalid_image() -> InferenceError {
    InferenceError::InvalidRequest(
        "Expected inline PNG, JPEG, PDF or UTF-8 text with the final user text",
    )
}

fn decode(url: &str) -> Result<RigMedia, InferenceError> {
    let (mime, data) = url
        .strip_prefix("data:")
        .and_then(|v| v.split_once(";base64,"))
        .ok_or_else(invalid_image)?;
    if data.len() > MAX_BODY_BYTES {
        return Err(invalid_image());
    }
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
    let count = messages.len();
    for (index, message) in messages.iter_mut().enumerate() {
        let last_user = message["role"] == "user" && index + 1 == count;
        let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        let mut offset = 0;
        for part in parts.iter() {
            if part["type"] != kind && part["type"] != file {
                offset += part["text"].as_str().map_or(0, str::len);
                continue;
            }
            if !last_user {
                return Err(invalid_image());
            }
            let pdf = part["type"] == file;
            let source = if field == "messages" {
                if part.as_object().is_none_or(|fields| fields.len() != 2) {
                    return Err(invalid_image());
                }
                &part[if pdf { "file" } else { "image_url" }]
            } else {
                part
            };
            let fields = source.as_object().ok_or_else(invalid_image)?;
            let url = if pdf {
                if fields
                    .keys()
                    .any(|key| !matches!(key.as_str(), "type" | "file_data" | "filename"))
                {
                    return Err(invalid_image());
                }
                &source["file_data"]
            } else {
                let key = if field == "messages" {
                    "url"
                } else {
                    "image_url"
                };
                if fields
                    .keys()
                    .any(|k| k != key && !matches!(k.as_str(), "type" | "detail"))
                    || !source["detail"].is_null() && source["detail"] != "auto"
                {
                    return Err(invalid_image());
                }
                &source[key]
            };
            let url = url.as_str().ok_or_else(invalid_image)?;
            let text_name = if pdf && url.starts_with("data:text/plain;base64,") {
                let name = match fields.get("filename") {
                    Some(value) => value.as_str().ok_or_else(invalid_image)?,
                    None => "document.txt",
                };
                let name = crate::core::storage::display_name(name).ok_or_else(invalid_image)?;
                if !name.to_ascii_lowercase().ends_with(".txt") || name.contains(['[', ']']) {
                    return Err(invalid_image());
                }
                Some(name)
            } else {
                None
            };
            if text_name.is_none()
                && (decode(url)?.has_pdf() != pdf
                    || pdf
                        && fields.get("filename").is_some_and(|name| {
                            name.as_str()
                                .is_none_or(|v| !v.to_ascii_lowercase().ends_with(".pdf"))
                        }))
            {
                return Err(invalid_image());
            }
            images.push(Inline {
                url: url.to_owned(),
                offset,
                pdf,
                text_name,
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
    driver: &crate::app::llm::rig::RigDriver,
    stored: &mut Value,
    inline: Option<Vec<Inline>>,
) -> Result<(Option<String>, Option<document::Coverage>), ApiError> {
    let Some(images) = inline else {
        return Ok((None, None));
    };
    if images.iter().any(|part| part.text_name.is_some()) {
        if images.len() != 1 || !matches!(request.output, Output::Text) {
            return Err(invalid("Expected one text document with a plain response"));
        }
        let part = images.into_iter().next().ok_or_else(ApiError::internal)?;
        let name = part.text_name.ok_or_else(ApiError::internal)?;
        let model = request.llm_id;
        let context: i32 = sqlx::query_scalar(
            "SELECT CASE WHEN context_length>0 THEN context_length ELSE 32000 END
             FROM public.llms WHERE id=$1 AND input_text AND deleted_at IS NULL",
        )
        .bind(model)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| invalid("This model does not accept text"))?;
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        let prompt = request.prompt.clone();
        let output = request.parameters.max_output_tokens;
        let envelope = stored["api_request"]["body"].to_string().len();
        let offset = part.offset;
        let data = part.url;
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
            document::prepare(text, prompt, name, context as usize, output, envelope)
        })
        .await
        .map_err(|_| ApiError::internal())??;
        let vectors = if let Some(actor) = actor
            && let Some(batch) = scan.inputs()
        {
            let result = match crate::app::llm::embedding_router::document_vectors(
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
        let (text, coverage) = scan.render(vectors)?;
        if let Some(call) = coverage.embedding_call {
            stored["api_request"]["document_embedding_call"] = json!(call);
        }
        stored["api_request"]["inline_text_context"] = json!(context);
        let sealed = key.encrypt(&format!("chat-text-v1:{requester}:{model}:{offset}:{text}"));
        return Ok((Some(sealed), Some(coverage)));
    }
    let pdf = images.iter().any(|part| part.pdf);
    let image = images.iter().any(|part| !part.pdf);
    if !matches!(request.output,Output::Text)
        || pdf && !driver.supports_client_pdf()
        || image && !driver.supports_client_image()
        || !sqlx::query_scalar::<_,bool>("SELECT (NOT $2 OR input_file) AND (NOT $3 OR input_image) FROM public.llms WHERE id=$1 AND deleted_at IS NULL")
            .bind(request.llm_id).bind(pdf).bind(image).fetch_optional(&state.pool).await?.unwrap_or(false) {
        return Err(invalid("The selected model does not support this media input"));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    if image {
        stored["api_request"]["inline_image"] = json!(true);
    }
    if pdf {
        stored["api_request"]["inline_pdf"] = json!(true);
    }
    let model = request.llm_id;
    let payload = if let [single] = images.as_slice() {
        format!(
            "chat-image-v2:{requester}:{model}:{}:{}",
            single.offset, single.url
        )
    } else {
        let data = serde_json::to_string(&images).map_err(|_| ApiError::internal())?;
        format!("chat-image-v3:{requester}:{model}:{data}")
    };
    Ok((Some(key.encrypt(&payload)), None))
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
            let media = decode(&part.url)?.at_offset(part.offset);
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
