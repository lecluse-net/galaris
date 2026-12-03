//! One governed, tool-free Deep provider slot on the existing call ledger.

use super::{
    Completed, Model as PhysicalModel, ReceiptDecoder, Submission as PhysicalSubmission, Wire,
    openrouter,
};
use crate::{
    call_admission::reserve_standalone_conversation,
    conversation_admission::{ConversationAuthorizer, ConversationKind, ConversationScope},
    responses::complete_standalone_reasoning_sse,
    sse::Decoder,
};
use galaris_database::{Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use reqwest::{Url, header::HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

type Tx<'a> = Transaction<'a, Postgres>;
const SOURCE: &str = "standalone-deep/v1";
const DEADLINE: Duration = Duration::from_secs(30);
const GROQ_MODEL: &str = "openai/gpt-oss-20b";
const GROQ_EFFORT: &str = "low";

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Provider {
    #[default]
    OpenAi,
    Groq,
    #[serde(rename = "openrouter")]
    OpenRouter,
}

impl Provider {
    pub fn code(self) -> &'static str {
        match self {
            Self::OpenAi => "openai-api",
            Self::Groq => "groq",
            Self::OpenRouter => openrouter::CATALOG,
        }
    }

    pub fn effort(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => None,
            Self::Groq => Some(GROQ_EFFORT),
            Self::OpenRouter => Some(openrouter::EFFORT),
        }
    }
}

pub struct Model {
    physical: PhysicalModel,
    provider: Provider,
}

impl Model {
    pub fn id(&self) -> i32 {
        self.physical.id
    }
    pub fn code(&self) -> &str {
        &self.physical.code
    }
    pub fn provider(&self) -> Provider {
        self.provider
    }
    pub fn encrypted_key(&self) -> &str {
        &self.physical.encrypted_key
    }
}

fn groq_endpoint(base: &str) -> Option<String> {
    let url = Url::parse(base).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path().trim_end_matches('/') != "/openai/v1"
    {
        return None;
    }
    let official =
        url.scheme() == "https" && url.host_str() == Some("api.groq.com") && url.port().is_none();
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    (official || local).then(|| format!("{}/responses", url.as_str().trim_end_matches('/')))
}

/// A tool-free Deep profile uses its agent's standard text model, not the
/// ordinary Chat selection. Keep the explicit admitted provider family and
/// wire controls throughout the session, including after an abandoned lease.
pub async fn model(tx: &mut Tx<'_>, profile: i32, lock: bool) -> Result<Option<Model>, Error> {
    if let Some(physical) = super::model(tx, Some(profile), lock)
        .await?
        .filter(super::supports_plain_plan)
    {
        return Ok(Some(Model {
            physical,
            provider: Provider::OpenAi,
        }));
    }
    let sql = format!(
        "SELECT l.id,l.code,l.llm_name,p.catalog_code,p.id AS provider,p.name AS provider_name,p.base_url,p.api_key,
                l.cost_per_input_token,l.cost_per_cached_input_token,l.cost_per_output_token
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_standard_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND (
                (p.catalog_code='groq' AND f.text_standard_reasoning_effort=$2 AND l.llm_name=$3
                    AND l.primary_capability='chat')
             OR (p.catalog_code=$4 AND f.text_standard_reasoning_effort=$5 AND l.llm_name=$6
                    AND (l.primary_capability='chat' OR l.service_capabilities @> '[\"chat\"]'::jsonb)))
            AND l.deleted_at IS NULL
            AND l.resource_type='model' AND NOT l.is_subscription
            AND l.input_text AND l.output_text
            AND p.provider_type='openai_compatible'
            AND p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb AND p.api_key IS NOT NULL {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    );
    let Some(row) = query(&sql)
        .bind(profile)
        .bind(GROQ_EFFORT)
        .bind(GROQ_MODEL)
        .bind(openrouter::CATALOG)
        .bind(openrouter::EFFORT)
        .bind(openrouter::MODEL)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    let base: &str = row.try_get("base_url")?;
    let (provider, wire, endpoint) = match row.try_get::<&str, _>("catalog_code")? {
        // Groq uses the same usage schema but retains its own reconciler for
        // portable item receipts whose terminal frame may omit the output.
        "groq" => (Provider::Groq, Wire::OpenAiReasoning, groq_endpoint(base)),
        openrouter::CATALOG => (
            Provider::OpenRouter,
            Wire::OpenRouterResponses,
            super::endpoint(base, Wire::OpenRouterResponses),
        ),
        _ => return Ok(None),
    };
    let Some(endpoint) = endpoint else {
        return Ok(None);
    };
    Ok(Some(Model {
        provider,
        physical: PhysicalModel {
            id: row.try_get("id")?,
            code: row.try_get("code")?,
            name: row.try_get("llm_name")?,
            profile_id: profile,
            reasoning_effort: provider.effort().map(str::to_owned),
            provider: row.try_get("provider")?,
            provider_name: row.try_get("provider_name")?,
            endpoint,
            wire,
            encrypted_key: row.try_get("api_key")?,
            rates: [
                row.try_get("cost_per_input_token")?,
                row.try_get("cost_per_cached_input_token")?,
                row.try_get("cost_per_output_token")?,
            ],
        },
    }))
}

pub struct Submission {
    physical: PhysicalSubmission,
    provider: Provider,
}

impl Submission {
    pub async fn send(self) -> Completed {
        let decode: Option<ReceiptDecoder> = match self.provider {
            Provider::OpenAi | Provider::OpenRouter => None,
            Provider::Groq => Some(groq_receipt),
        };
        self.physical.send_with_decoder(decode).await
    }
}

pub struct Slot<'a> {
    pub session: &'a str,
    pub submission: &'a str,
    pub lease: &'a str,
    pub agent: i32,
    pub model: i32,
    pub provider: Provider,
}

fn correlation(slot: &Slot<'_>) -> String {
    format!("{SOURCE}:{}", slot.lease)
}

pub fn credential_is_usable(key: &str) -> bool {
    let key = key.trim();
    !key.is_empty() && HeaderValue::from_str(&format!("Bearer {key}")).is_ok()
}

pub async fn reserve<C: ConversationAuthorizer>(
    tx: &mut Tx<'_>,
    slot: &Slot<'_>,
    model: Model,
    key: &str,
    history: Value,
    prompt: &str,
    instructions: &str,
) -> Result<Option<Submission>, Error> {
    if !credential_is_usable(key) || slot.model != model.id() || slot.provider != model.provider() {
        return Ok(None);
    }
    let Ok(mut authorization) = HeaderValue::from_str(&format!("Bearer {}", key.trim())) else {
        return Ok(None);
    };
    authorization.set_sensitive(true);
    let Model {
        physical: model,
        provider,
    } = model;
    let body = match provider {
        Provider::OpenAi => json!({"model":model.name,"input":history,"stream":true,"store":false}),
        Provider::Groq => {
            json!({"model":model.name,"input":history,"stream":true,"reasoning":{"effort":GROQ_EFFORT}})
        }
        Provider::OpenRouter => {
            // Same typed, public history and provider receipt as ordinary
            // OpenRouter text Chat, on the Deep-owned session and call slot.
            let Some(body) = openrouter::body(&history, instructions) else {
                return Ok(None);
            };
            body
        }
    };
    let outcome = reserve_standalone_conversation::<C>(
        tx,
        slot.submission.into(),
        model.provider,
        ConversationScope {
            attempt_id: slot.lease.into(),
            model_id: model.id,
            model_code: model.code,
            reasoning_effort: model.reasoning_effort.clone(),
            request_limit: Some(1),
            effective_limit: 1,
            contact_catalog: Some(crate::standalone_conversation::internal_contact_catalog()),
            kind: ConversationKind::Deep,
        },
        json!({
            "agent_id":slot.agent, "agent_run_id":slot.submission, "deep_session_id":slot.session,
            "deep_submission_id":slot.submission, "llm_id":model.id, "purpose":"conversation.deep",
            "provider_code":provider.code(), "provider_name":model.provider_name, "reasoning_effort":provider.effort(),
            "requested_model":model.name, "effective_model":model.name, "correlation_ref":correlation(slot),
            "prompt":prompt, "system_prompt":instructions, "request_messages":history,
            "stream":true, "is_subscription":false,
        }),
    )
    .await?;
    Ok((outcome["state"] == "admitted").then_some(Submission {
        provider,
        physical: PhysicalSubmission {
            endpoint: model.endpoint,
            authorization,
            body,
            wire: model.wire,
            reasoning_effort: model.reasoning_effort,
            model: model.name,
            rates: model.rates,
            deadline: DEADLINE,
        },
    }))
}

/// Never settle a call chosen only by its UUID. It must still be the exact
/// physical request admitted for this Deep lease, including during recovery.
pub async fn record(
    tx: &mut Tx<'_>,
    settings: &Settings,
    slot: &Slot<'_>,
    completed: Completed,
) -> Result<Option<String>, String> {
    let db = |error| settings.diagnostic(&error);
    let scoped = query_scalar::<_, bool>(
        "SELECT true FROM public.llm_calls
          WHERE id=$1::text::uuid AND agent_run_id=id AND deep_submission_id=id AND deep_session_id=$2::text::uuid
            AND agent_id=$3 AND correlation_ref=$4 AND purpose='conversation.deep'
            AND llm_id=$5 AND provider_code=$6 AND reasoning_effort IS NOT DISTINCT FROM $7
            AND status='running' AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(slot.submission)
    .bind(slot.session)
    .bind(slot.agent)
    .bind(correlation(slot))
    .bind(slot.model)
    .bind(slot.provider.code())
    .bind(slot.provider.effort())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    if scoped != Some(true) {
        return Ok(None);
    }
    completed
        .record_conversation(tx, settings, slot.submission.into())
        .await?;
    query_scalar(
        "SELECT response_text FROM public.llm_calls
          WHERE id=$1::text::uuid AND status='completed' AND upstream_request_id IS NOT NULL
            AND btrim(response_text)<>'' AND tool_calls='[]'::jsonb",
    )
    .bind(slot.submission)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)
}

#[derive(Default)]
struct ItemEvidence {
    id: String,
    kind: Option<String>,
    done: Option<Value>,
}

fn item_identity<'a>(
    items: &'a mut BTreeMap<u64, ItemEvidence>,
    position: u64,
    id: &str,
) -> Result<&'a mut ItemEvidence, &'static str> {
    if position >= 64
        || id.is_empty()
        || id.len() > 300
        || id.contains('\0')
        || items
            .iter()
            .any(|(index, item)| *index != position && item.id == id)
    {
        return Err("invalid or duplicate Groq Deep item identity");
    }
    let item = items.entry(position).or_default();
    if item.id.is_empty() {
        item.id = id.into();
    } else if item.id != id {
        return Err("contradictory Groq Deep item identity");
    }
    Ok(item)
}

fn typed_item<'a>(
    items: &'a mut BTreeMap<u64, ItemEvidence>,
    position: u64,
    value: &Value,
) -> Result<&'a mut ItemEvidence, &'static str> {
    let kind = value["type"]
        .as_str()
        .filter(|kind| matches!(*kind, "message" | "reasoning"))
        .ok_or("unsupported Groq Deep output")?;
    let id = value["id"]
        .as_str()
        .ok_or("missing Groq Deep item identity")?;
    let item = item_identity(items, position, id)?;
    if item.kind.as_deref().is_some_and(|earlier| earlier != kind) {
        return Err("contradictory Groq Deep output type");
    }
    item.kind.get_or_insert_with(|| kind.into());
    Ok(item)
}

/// Portable Groq can put all the final items in item.done and leave terminal
/// output empty. Reconcile only exact typed evidence, never present deltas or
/// a provider reasoning prefix as the user's final reply.
fn groq_receipt(stream: &[u8]) -> Result<(String, Value), &'static str> {
    let mut decoder = Decoder::default();
    let mut items: BTreeMap<u64, ItemEvidence> = BTreeMap::new();
    let mut response_id: Option<String> = None;
    let mut terminal = None;
    decoder.push(stream, |data, event_name| {
        if data == b"[DONE]" {
            return if terminal.is_some() {
                Ok(())
            } else {
                Err("Groq Deep ended without its receipt")
            };
        }
        if terminal.is_some() {
            return Err("data followed the Groq Deep receipt");
        }
        let event: Value = serde_json::from_slice(data).map_err(|_| "invalid Groq Deep SSE")?;
        let kind = event["type"]
            .as_str()
            .ok_or("missing Groq Deep event type")?;
        if !event_name.is_empty() && event_name != kind.as_bytes() {
            return Err("Groq Deep event type disagrees with SSE");
        }
        match kind {
            "response.created" | "response.in_progress" | "response.completed" => {
                let Some(id) = event["response"]["id"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 300)
                else {
                    return Err("missing Groq Deep response identity");
                };
                if response_id.as_deref().is_some_and(|earlier| earlier != id) {
                    return Err("contradictory Groq Deep response identity");
                }
                response_id.get_or_insert_with(|| id.into());
                if kind != "response.completed" {
                    return Ok(());
                }
                let mut receipt = event["response"].clone();
                if receipt["model"] != GROQ_MODEL || receipt["status"] != "completed" {
                    return Err("Groq Deep did not complete the admitted model");
                }
                let output = receipt["output"]
                    .as_array_mut()
                    .ok_or("missing Groq Deep output")?;
                if output.is_empty() {
                    for (expected, (index, item)) in items.iter_mut().enumerate() {
                        if *index != expected as u64 {
                            return Err("incomplete Groq Deep output sequence");
                        }
                        output.push(
                            item.done
                                .take()
                                .ok_or("missing Groq Deep item completion")?,
                        );
                    }
                } else {
                    if items.keys().any(|index| *index >= output.len() as u64) {
                        return Err("Groq Deep omitted a streamed output");
                    }
                    for (index, value) in output.iter().enumerate() {
                        let item = typed_item(&mut items, index as u64, value)?;
                        if item.done.as_ref().is_some_and(|done| {
                            // Transport metadata may be omitted in a full
                            // receipt, but message identity and content agree.
                            ["role", "status", "phase", "content"]
                                .iter()
                                .any(|key| done[*key] != value[*key])
                        }) {
                            return Err("contradictory completed Groq Deep item");
                        }
                    }
                }
                terminal = Some(receipt);
            }
            "response.output_item.added" | "response.output_item.done" => {
                let index = event["output_index"]
                    .as_u64()
                    .ok_or("missing Groq Deep output index")?;
                let item = typed_item(&mut items, index, &event["item"])?;
                if item.done.is_some() {
                    return Err("repeated Groq Deep item completion");
                }
                if kind == "response.output_item.done" {
                    item.done = Some(event["item"].clone());
                }
            }
            "response.content_part.added"
            | "response.content_part.done"
            | "response.output_text.delta"
            | "response.output_text.done"
            | "response.reasoning_text.delta"
            | "response.reasoning_text.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning_summary_text.done" => {
                let index = event["output_index"]
                    .as_u64()
                    .ok_or("missing Groq Deep fragment index")?;
                let id = event["item_id"]
                    .as_str()
                    .ok_or("missing Groq Deep fragment identity")?;
                if item_identity(&mut items, index, id)?.done.is_some() {
                    return Err("fragment followed completed Groq Deep item");
                }
            }
            _ => return Err("unsupported Groq Deep SSE event"),
        }
        Ok(())
    })?;
    decoder.finish()?;
    let terminal = terminal.ok_or("Groq Deep omitted its completed receipt")?;
    // Feed the checked, canonical terminal into the existing reasoning-aware
    // final-answer verifier. The raw reasoning is never stored or replayed.
    let frame = json!({"type":"response.completed", "response":terminal});
    complete_standalone_reasoning_sse(format!("data: {frame}\n\n").as_bytes(), GROQ_EFFORT)
}
