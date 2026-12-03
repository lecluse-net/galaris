//! A single tool-free provider slot for the standalone Task worker.

#[path = "standalone_deep.rs"]
pub mod deep;
#[path = "standalone_topic_creation.rs"]
pub mod topic_creation;

#[path = "standalone_conversation_anthropic_tool.rs"]
mod conversation_anthropic_tool;
#[path = "standalone_openrouter.rs"]
pub(super) mod openrouter;

#[path = "standalone_openrouter_documentation_read.rs"]
pub(crate) mod openrouter_documentation_read;
#[path = "standalone_openrouter_tool_set.rs"]
pub(super) mod openrouter_tool_set;
#[path = "standalone_perplexity_voice.rs"]
mod perplexity_voice;
#[path = "standalone_mistral_voice.rs"]
mod mistral_voice;

use std::time::Duration;

use galaris_database::{Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use reqwest::{Client, Url, header, redirect::Policy};
use serde_json::{Value, json};

use crate::{
    call_admission::{TaskAuthorizer, reserve_standalone_task},
    call_lifecycle::{Candidate, FailureWriter, Trace, settle_standalone_call, settle_standalone_task},
    conversation_admission::ConversationAuthorizer,
    responses::{GatewayFunction, complete_huggingface_voice_sse, complete_serial_tool_sse,
        complete_standalone_reasoning_sse, complete_tool_free_sse},
    standalone_anthropic, standalone_chat, standalone_gemini,
    text_wire::standalone_openai_body,
};

type Tx<'a> = Transaction<'a, Postgres>;
const SOURCE: &str = "standalone-task/v1";
const PURPOSE: &str = "agent.exec";
const LIMIT: usize = 1024 * 1024;

pub struct Model {
    pub id: i32,
    pub code: String,
    pub name: String,
    pub profile_id: i32,
    pub reasoning_effort: Option<String>,
    provider: i32,
    provider_name: String,
    endpoint: String,
    wire: Wire,
    pub encrypted_key: String,
    rates: [Option<f64>; 3],
}

#[derive(Clone, Copy)]
enum Wire {
    OpenAiResponses,
    OpenAiReasoning,
    OpenRouterResponses,
    OpenRouterToolSet,
    DeepSeekChat,
    DeepSeekTextChat,
    AnthropicMessages,
    AnthropicChat,
    GeminiChat,
    HuggingFaceVoice,
    PerplexityVoice,
    MistralVoice,
}

impl Wire {
    fn catalog(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning => "openai-api",
            Self::OpenRouterResponses | Self::OpenRouterToolSet => openrouter::CATALOG,
            Self::DeepSeekChat | Self::DeepSeekTextChat => standalone_chat::CATALOG,
            Self::AnthropicMessages | Self::AnthropicChat => standalone_anthropic::CATALOG,
            Self::GeminiChat => standalone_gemini::CATALOG,
            Self::HuggingFaceVoice => "huggingface",
            Self::PerplexityVoice => "perplexity",
            Self::MistralVoice => "mistral",
        }
    }

    fn host(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning => "api.openai.com",
            Self::OpenRouterResponses | Self::OpenRouterToolSet => openrouter::HOST,
            Self::DeepSeekChat | Self::DeepSeekTextChat => standalone_chat::HOST,
            Self::AnthropicMessages | Self::AnthropicChat => standalone_anthropic::HOST,
            Self::GeminiChat => standalone_gemini::HOST,
            Self::HuggingFaceVoice => "router.huggingface.co",
            Self::PerplexityVoice => "api.perplexity.ai",
            Self::MistralVoice => "api.mistral.ai",
        }
    }

    fn base_path(self) -> &'static str {
        match self {
            Self::GeminiChat => standalone_gemini::BASE_PATH,
            Self::OpenRouterResponses | Self::OpenRouterToolSet => openrouter::BASE_PATH,
            _ => "/v1",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning | Self::OpenRouterResponses | Self::OpenRouterToolSet
            | Self::HuggingFaceVoice | Self::PerplexityVoice => "/responses",
            Self::DeepSeekChat | Self::DeepSeekTextChat | Self::AnthropicChat | Self::MistralVoice => standalone_chat::PATH,
            Self::AnthropicMessages => standalone_anthropic::PATH,
            Self::GeminiChat => standalone_gemini::PATH,
        }
    }

    fn messages(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning | Self::OpenRouterResponses | Self::OpenRouterToolSet
            | Self::HuggingFaceVoice | Self::PerplexityVoice => "input",
            Self::DeepSeekChat | Self::DeepSeekTextChat | Self::AnthropicMessages | Self::AnthropicChat
            | Self::GeminiChat | Self::MistralVoice => "messages",
        }
    }

    fn finish_reason(self) -> &'static str {
        match self {
            Self::OpenAiResponses | Self::OpenAiReasoning | Self::OpenRouterResponses | Self::OpenRouterToolSet
            | Self::HuggingFaceVoice | Self::PerplexityVoice => "completed",
            Self::DeepSeekChat | Self::DeepSeekTextChat | Self::AnthropicChat | Self::GeminiChat | Self::MistralVoice => "stop",
            Self::AnthropicMessages => "end_turn",
        }
    }
}

fn endpoint(base: &str, wire: Wire) -> Option<String> {
    let url = Url::parse(base).ok()?;
    if !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some()
        || url.path().trim_end_matches('/') != wire.base_path()
    {
        return None;
    }
    let official = url.scheme() == "https"
        && url.host_str() == Some(wire.host()) && url.port().is_none();
    let local = url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    (official || local).then(|| format!("{}{}", url.as_str().trim_end_matches('/'), wire.path()))
}

/// Resolve the existing standard model of an explicit or instance-default profile.
/// Lock the provider with the same mode as physical admission (avoids a lock upgrade).
pub async fn model(tx: &mut Tx<'_>, explicit_profile: Option<i32>, lock: bool) -> Result<Option<Model>, Error> {
    select_model(tx, explicit_profile, lock, false).await
}

/// Direct EXEC can use the installed OpenRouter text model without granting
/// that wire to Planner decisions, recovery, or synthesis.
pub async fn direct_task_model(tx: &mut Tx<'_>, explicit_profile: Option<i32>, lock: bool) -> Result<Option<Model>, Error> {
    select_model(tx, explicit_profile, lock, true).await
}

async fn select_model(tx: &mut Tx<'_>, explicit_profile: Option<i32>, lock: bool, direct_task: bool) -> Result<Option<Model>, Error> {
    let profile = if let Some(id) = explicit_profile { Some(id) } else {
        query_scalar::<_, String>(if lock {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL FOR SHARE"
        } else {
            "SELECT btrim(value) FROM public.params WHERE name=$1 AND value IS NOT NULL"
        })
            .bind(crate::dbadmin::CURRENT_PARAM).fetch_optional(&mut **tx).await?
            .and_then(|value| value.parse::<i32>().ok())
    };
    let Some(profile) = profile else { return Ok(None) };
    let sql = format!(
        "SELECT l.id, l.code, l.llm_name, l.cost_per_input_token, l.cost_per_cached_input_token,
                l.cost_per_output_token, p.id AS provider, p.name, p.base_url, p.api_key,
                p.catalog_code, f.text_standard_reasoning_effort
           FROM public.llm_profiles f JOIN public.llms l ON l.id=f.text_standard_llm_id
           JOIN public.llm_providers p ON p.id=l.llm_provider_id
          WHERE f.id=$1 AND l.deleted_at IS NULL
            AND l.resource_type='model' AND NOT l.is_subscription
            AND l.input_text AND l.output_text
            AND ((p.catalog_code IN ('openai-api','deepseek','anthropic-api','gemini') AND l.primary_capability='chat')
              OR ($2 AND p.catalog_code=$3 AND l.llm_name=$4 AND f.text_standard_reasoning_effort=$5
                AND (l.primary_capability='chat' OR l.service_capabilities @> jsonb_build_array('chat'::text))))
            AND p.provider_type='openai_compatible'
            AND p.is_active AND p.deleted_at IS NULL AND p.user_id IS NULL
            AND p.oauth_credentials IS NULL AND p.configuration='{{}}'::jsonb
            AND p.api_key IS NOT NULL {}",
        if lock { "FOR NO KEY UPDATE OF p FOR SHARE OF f,l" } else { "" },
    );
    let task_openrouter = direct_task && explicit_profile == Some(profile);
    let row = query(&sql).bind(profile).bind(task_openrouter)
        .bind(openrouter::CATALOG).bind(openrouter::MODEL).bind(openrouter::EFFORT)
        .fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(None) };
    let name: String = row.try_get("llm_name")?;
    let effort: Option<&str> = row.try_get("text_standard_reasoning_effort")?;
    let wire = match row.try_get::<&str, _>("catalog_code")? {
        "openai-api"
            if ["gpt-4o", "gpt-4.1"].iter().any(|family| name == *family
                || name.strip_prefix(family).is_some_and(|suffix| suffix.starts_with('-')))
                && !crate::openai_profile::profile(&name, false).supports_reasoning =>
            Wire::OpenAiResponses,
        "openai-api" if effort.is_some_and(|effort| crate::openai_profile::standalone_reasoning(&name, effort)) =>
            Wire::OpenAiReasoning,
        standalone_chat::CATALOG if standalone_chat::qualified(&name, effort) =>
            Wire::DeepSeekChat,
        standalone_anthropic::CATALOG if explicit_profile == Some(profile) && standalone_anthropic::qualified(&name, effort) =>
            Wire::AnthropicMessages,
        standalone_gemini::CATALOG if explicit_profile == Some(profile) && standalone_gemini::qualified(&name, effort) =>
            Wire::GeminiChat,
        openrouter::CATALOG if task_openrouter && openrouter::qualified(&name, effort) => {
            // An instance fallback is optional. Do not silently drop it on
            // this new route. A busy writer cannot be raced into a provider call.
            if lock && !query_scalar::<_, bool>(
                "SELECT pg_try_advisory_xact_lock_shared(hashtext('app.llm.default-fallback-profile'))",
            ).fetch_one(&mut **tx).await? {
                return Ok(None);
            }
            if query_scalar::<_, i32>(if lock {
                "SELECT id FROM public.llm_profiles WHERE is_default_fallback AND id<>$1
                    AND text_standard_llm_id<>$2 LIMIT 1 FOR SHARE"
            } else {
                "SELECT id FROM public.llm_profiles WHERE is_default_fallback AND id<>$1
                    AND text_standard_llm_id<>$2 LIMIT 1"
            }).bind(profile).bind(row.try_get::<i32, _>("id")?)
                .fetch_optional(&mut **tx).await?.is_some()
            {
                return Ok(None);
            }
            Wire::OpenRouterResponses
        }
        _ => return Ok(None),
    };
    let reasoning_effort = match wire {
        Wire::OpenAiReasoning | Wire::GeminiChat | Wire::OpenRouterResponses | Wire::OpenRouterToolSet => effort.map(str::to_owned),
        Wire::DeepSeekChat => effort.filter(|effort| *effort != "none").map(str::to_owned),
        Wire::OpenAiResponses | Wire::DeepSeekTextChat | Wire::AnthropicMessages
        | Wire::AnthropicChat | Wire::HuggingFaceVoice | Wire::PerplexityVoice | Wire::MistralVoice => None,
    };
    let Some(endpoint) = endpoint(row.try_get("base_url")?, wire) else { return Ok(None) };
    Ok(Some(Model {
        id: row.try_get("id")?,
        code: row.try_get("code")?,
        name,
        profile_id: profile,
        reasoning_effort,
        provider: row.try_get("provider")?,
        provider_name: row.try_get("name")?,
        endpoint,
        wire,
        encrypted_key: row.try_get("api_key")?,
        rates: [row.try_get("cost_per_input_token")?, row.try_get("cost_per_cached_input_token")?,
                row.try_get("cost_per_output_token")?],
    }))
}

pub struct Slot<'a> {
    pub run: &'a str,
    pub task: &'a str,
    pub attempt: &'a str,
    pub agent: i32,
}

/// Each tool-free PLAN stage owns a different call purpose and an exact
/// execution-attempt receipt. The ordinary standalone EXEC path is unchanged.
#[derive(Clone, Copy)]
pub enum PlanStage {
    Planner,
    Recovery,
    Leaf,
    Summary,
}

impl PlanStage {
    fn purpose(self) -> &'static str {
        match self {
            Self::Planner => "agent.plan",
            Self::Recovery => "agent.planning_recovery",
            Self::Leaf => PURPOSE,
            Self::Summary => "agent.plan.synthesis",
        }
    }

    fn witness(self) -> &'static str {
        match self {
            Self::Planner => "planner",
            Self::Recovery => "recovery",
            Self::Leaf => "leaf",
            Self::Summary => "summary",
        }
    }
}

pub fn supports_plain_plan(model: &Model) -> bool {
    matches!(model.wire, Wire::OpenAiResponses) && model.reasoning_effort.is_none()
}

/// Flat PLAN, including its text-only recovery decision, can also use the
/// qualified direct DeepSeek model. None on that wire is explicitly non-thinking.
pub fn supports_flat_plan(model: &Model) -> bool {
    supports_plain_plan(model)
        || matches!(model.wire, Wire::DeepSeekChat) && model.reasoning_effort.is_none()
}

pub enum State {
    Unsubmitted,
    Running,
    Ambiguous,
    Interrupted { cost: f64 },
    Paused { cost: f64 },
    Failed { cost: f64 },
    Complete { text: String, cost: f64, usage: Value },
}

pub async fn occupied(tx: &mut Tx<'_>, run: &str) -> Result<bool, Error> {
    query_scalar("SELECT EXISTS (SELECT 1 FROM public.llm_calls WHERE id=$1::text::uuid)")
        .bind(run).fetch_one(&mut **tx).await
}

/// The slot UUID is also its one permitted physical call UUID. All provenance
/// is checked again. An occupied but mismatched slot fails closed.
pub async fn receipt(tx: &mut Tx<'_>, slot: &Slot<'_>, model: i32) -> Result<State, Error> {
    slot_receipt(tx, slot, model, None).await
}

pub async fn plan_stage_receipt(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: i32, stage: PlanStage,
) -> Result<State, Error> {
    slot_receipt(tx, slot, model, Some(stage)).await
}

async fn slot_receipt(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: i32, stage: Option<PlanStage>,
) -> Result<State, Error> {
    let row = query(
        "SELECT c.status, c.response_text, c.upstream_request_id, c.cost, c.finish_reason,
                jsonb_build_object(
                  'input_tokens', c.input_tokens, 'output_tokens', c.output_tokens,
                  'cache_read_tokens', c.cache_read_tokens, 'cache_write_tokens', c.cache_write_tokens,
                  'reasoning_tokens', c.reasoning_tokens, 'requests', 1, 'cost', c.cost,
                  'token_quality',
                    CASE WHEN c.usage ?& array['input_tokens','output_tokens'] THEN 'exact' ELSE 'unknown' END,
                  'cost_quality', CASE c.usage#>>'{_galaris_cost,source}'
                    WHEN 'provider' THEN 'exact' WHEN 'pricing' THEN 'estimated' ELSE 'unknown' END
                ) AS usage, coalesce(
              c.task_id=$2::text::uuid AND c.agent_run_id=$1::text::uuid
              AND c.agent_id=$3 AND c.llm_id=$4 AND c.purpose=$5
              AND c.correlation_ref=$6 AND c.deleted_at IS NULL
              AND NOT c.is_subscription AND a.task_id=c.task_id
              AND a.data->'agent_run'->>'request_run_id'=$1
              AND c.reasoning_effort IS NOT DISTINCT FROM (a.data->'agent_run'->>'reasoning_effort')
              AND a.data->'agent_run'->>'task_admission'=$6
              AND ($8::text IS NULL OR (a.id=$7::text::uuid
                    AND a.data->'agent_run'->>'standalone_plan_stage'=$8)), false) AS bound
           FROM public.llm_calls c LEFT JOIN public.task_attempts a ON a.id=c.task_attempt_id
          WHERE c.id=$1::text::uuid FOR UPDATE OF c",
    ).bind(slot.run).bind(slot.task).bind(slot.agent).bind(model)
        .bind(stage.map_or(PURPOSE, PlanStage::purpose)).bind(SOURCE)
        .bind(slot.attempt).bind(stage.map(PlanStage::witness))
        .fetch_optional(&mut **tx).await?;
    let Some(row) = row else { return Ok(State::Unsubmitted) };
    if !row.try_get::<bool, _>("bound")? {
        return Err(Error::Protocol("unbound standalone Task provider slot".into()));
    }
    let cost: f64 = row.try_get("cost")?;
    match row.try_get::<&str, _>("status")? {
        "completed" => {
            let text: String = row.try_get("response_text")?;
            if !text.trim().is_empty()
                && row.try_get::<Option<&str>, _>("upstream_request_id")?.is_some_and(|id| !id.is_empty())
            {
                return Ok(State::Complete { text, cost, usage: row.try_get("usage")? });
            }
            Ok(State::Ambiguous)
        }
        "running" => Ok(State::Running),
        "cancelled" if row.try_get::<Option<&str>, _>("finish_reason")? == Some("manual_call_recovery") =>
            Ok(State::Interrupted { cost }),
        "cancelled" if row.try_get::<Option<&str>, _>("finish_reason")? == Some("task_pause") =>
            Ok(State::Paused { cost }),
        "cancelled" if stage.is_some()
            && row.try_get::<Option<&str>, _>("finish_reason")? == Some("task_plan_lease_ended") =>
            Ok(State::Interrupted { cost }),
        "failed" | "error" => Ok(State::Failed { cost }),
        _ => Ok(State::Ambiguous),
    }
}

pub struct Submission {
    endpoint: String,
    authorization: header::HeaderValue,
    body: Value,
    wire: Wire,
    reasoning_effort: Option<String>,
    model: String,
    rates: [Option<f64>; 3],
    deadline: Duration,
}

pub(crate) fn plain_conversation_submission(
    base: &str, name: String, key: &str, input: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    let wire = Wire::OpenAiResponses;
    let endpoint = endpoint(base, wire)?;
    if key.is_empty() { return None; }
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    let body = json!({"model":name, "input":input, "stream":true, "store":false});
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: None, model: name, rates, deadline,
    })
}

pub(crate) fn qualified_plain_openai(base: &str, name: &str, effort: Option<&str>) -> bool {
    matches!(effort, None | Some("none")) && endpoint(base, Wire::OpenAiResponses).is_some()
        && ["gpt-4o", "gpt-4.1"].iter().any(|family| name == *family
            || name.strip_prefix(family).is_some_and(|suffix| suffix.starts_with('-')))
        && !crate::openai_profile::profile(name, false).supports_reasoning
}

pub(crate) fn qualified_normal_openrouter(base: &str, name: &str, effort: Option<&str>) -> bool {
    openrouter::qualified(name, effort) && endpoint(base, Wire::OpenRouterResponses).is_some()
}

pub(crate) fn normal_openrouter_submission(
    base: &str, name: &str, key: &str, history: &Value, instructions: &str,
    rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    openrouter_submission(base, name, key, openrouter::body(history, instructions)?, rates, deadline)
}

pub(crate) fn openrouter_documentation_submission(
    base: &str, name: &str, key: &str, history: &Value, instructions: &str, answer: bool,
    rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    openrouter_submission(base, name, key, openrouter_documentation_read::body(history, instructions, answer)?, rates, deadline)
}

pub(super) fn openrouter_tool_set_submission(
    base: &str, name: &str, key: &str, body: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    openrouter_submission_wire(Wire::OpenRouterToolSet, base, name, key, body, rates, deadline)
}

fn openrouter_submission(
    base: &str, name: &str, key: &str, body: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    openrouter_submission_wire(Wire::OpenRouterResponses, base, name, key, body, rates, deadline)
}

fn openrouter_submission_wire(
    wire: Wire, base: &str, name: &str, key: &str, body: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    if key.is_empty() || !openrouter::qualified(name, Some(openrouter::EFFORT)) { return None; }
    let endpoint = endpoint(base, wire)?;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    Some(Submission {
        endpoint, authorization, body, wire,
        reasoning_effort: Some(openrouter::EFFORT.into()), model: name.into(), rates, deadline,
    })
}

pub(crate) fn qualified_voice_huggingface(base: &str, name: &str, effort: Option<&str>) -> bool {
    name == "openai/gpt-oss-120b" && effort == Some("none")
        && endpoint(base, Wire::HuggingFaceVoice).is_some()
}

pub(crate) fn qualified_voice_perplexity(base: &str, name: &str, effort: Option<&str>) -> bool {
    name == "openai/gpt-5.6-luna" && effort == Some("none")
        && endpoint(base, Wire::PerplexityVoice).is_some()
}

pub(super) const VOICE_MISTRAL_503: &str = "primary_http_503_before_stream";

pub(super) fn qualified_voice_mistral(base: &str, name: &str, effort: Option<&str>) -> bool {
    name == mistral_voice::MODEL && effort == Some("none") && endpoint(base, Wire::MistralVoice).is_some()
}

pub(super) fn plain_voice_mistral_submission(
    base: &str, name: &str, key: &str, history: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    if key.is_empty() || !qualified_voice_mistral(base, name, Some("none")) { return None; }
    let wire = Wire::MistralVoice;
    let endpoint = endpoint(base, wire)?;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    Some(Submission { endpoint, authorization, body:mistral_voice::body(history), wire,
        reasoning_effort:Some("none".into()), model:name.into(), rates, deadline })
}

pub(crate) fn plain_voice_perplexity_submission(
    base: &str, name: String, key: &str, input: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    if key.is_empty() || !qualified_voice_perplexity(base, &name, Some("none")) { return None; }
    let wire = Wire::PerplexityVoice;
    let endpoint = endpoint(base, wire)?;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    let body = perplexity_voice::body(&name, &input)?;
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: Some("none".into()), model: name, rates, deadline,
    })
}

pub(crate) fn plain_voice_huggingface_submission(
    base: &str, name: String, key: &str, input: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    if key.is_empty() || !qualified_voice_huggingface(base, &name, Some("none")) { return None; }
    let wire = Wire::HuggingFaceVoice;
    let endpoint = endpoint(base, wire)?;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    // The local effort means no reasoning controls or response handles are sent.
    // The router may still return private reasoning beside its final answer.
    let body = json!({"model":name, "input":input, "stream":true});
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: Some("none".into()), model: name, rates, deadline,
    })
}

// Exact response-only cohort already used by the hybrid Voice path.
const VOICE_OPENAI_EFFORT: &str = "low";

pub(crate) fn qualified_voice_openai_reasoning(base: &str, name: &str, effort: Option<&str>) -> bool {
    effort == Some(VOICE_OPENAI_EFFORT)
        && crate::openai_profile::standalone_reasoning(name, VOICE_OPENAI_EFFORT)
        && endpoint(base, Wire::OpenAiReasoning).is_some()
}

pub(crate) fn voice_openai_reasoning_submission(
    base: &str, name: String, key: &str, input: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    if key.is_empty() || !qualified_voice_openai_reasoning(base, &name, Some(VOICE_OPENAI_EFFORT)) {
        return None;
    }
    let wire = Wire::OpenAiReasoning;
    let endpoint = endpoint(base, wire)?;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    // Keep the historical provider envelope but store and speak only the
    // final answer. The later Voice turn receives the canonical public text
    // history, never an encrypted item or an upstream response handle.
    let body = json!({
        "model":name, "input":input, "stream":true, "store":false,
        "include":["reasoning.encrypted_content"],
        "reasoning":{"effort":VOICE_OPENAI_EFFORT,"context":"all_turns","summary":"auto"},
    });
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: Some(VOICE_OPENAI_EFFORT.into()),
        model: name, rates, deadline,
    })
}

/// Browser Voice uses the existing direct Task Chat codec in its qualified
/// non-thinking mode, preserving the completed public conversation history.
pub(crate) fn qualified_voice_deepseek(base: &str, name: &str, effort: Option<&str>) -> bool {
    effort == Some("none") && standalone_chat::qualified(name, effort)
        && endpoint(base, Wire::DeepSeekChat).is_some()
}

pub(crate) fn plain_voice_deepseek_submission(
    base: &str, name: String, key: &str, messages: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    if key.is_empty() || !qualified_voice_deepseek(base, &name, Some("none")) { return None; }
    let wire = Wire::DeepSeekChat;
    let endpoint = endpoint(base, wire)?;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    let mut body = standalone_chat::body(name.clone(), String::new(), String::new(), None);
    body["messages"] = messages;
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: None, model: name, rates, deadline,
    })
}

pub(crate) fn plain_text_deepseek_submission(
    base: &str, name: String, key: &str, messages: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    let mut submission = plain_voice_deepseek_submission(base, name, key, messages, rates, deadline)?;
    submission.wire = Wire::DeepSeekTextChat;
    submission.reasoning_effort = Some("none".into());
    Some(submission)
}

pub(crate) fn qualified_voice_gemini(base: &str, name: &str, effort: Option<&str>) -> bool {
    standalone_gemini::qualified(name, effort) && endpoint(base, Wire::GeminiChat).is_some()
}

pub(crate) fn qualified_voice_anthropic_chat(base: &str, name: &str, effort: Option<&str>) -> bool {
    standalone_anthropic::qualified(name, effort) && endpoint(base, Wire::AnthropicChat).is_some()
}

pub(crate) fn plain_voice_anthropic_chat_submission(
    base: &str, name: String, key: &str, messages: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    if key.is_empty() || !qualified_voice_anthropic_chat(base, &name, Some("none")) { return None; }
    let wire = Wire::AnthropicChat;
    let endpoint = endpoint(base, wire)?;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    // The historical Voice request used OpenAI-compatible Chat, not Messages.
    // Sonnet's default is non-thinking here. The selected "none" is applied
    // durably at admission, not forwarded as an ignored effort option.
    let body = json!({"model":name, "messages":messages, "stream":true,
        "stream_options":{"include_usage":true}});
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: Some("none".into()),
        model: name, rates, deadline,
    })
}

pub(crate) fn plain_voice_gemini_submission(
    base: &str, name: String, key: &str, messages: Value, rates: [Option<f64>; 3], deadline: Duration,
) -> Option<Submission> {
    let wire = Wire::GeminiChat;
    let endpoint = endpoint(base, wire)?;
    if key.is_empty() { return None; }
    let mut body = standalone_gemini::body(name.clone(), String::new(), String::new());
    let effort = body["reasoning_effort"].as_str()?.to_owned();
    if !standalone_gemini::qualified(&name, Some(&effort)) { return None; }
    body["messages"] = messages;
    let mut authorization = header::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    authorization.set_sensitive(true);
    Some(Submission {
        endpoint, authorization, body, wire, reasoning_effort: Some(effort), model: name, rates, deadline,
    })
}

pub async fn reserve<A: TaskAuthorizer, C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: Model, key: String, prompt: String,
    instructions: String, deadline: Duration,
) -> Result<Result<Submission, String>, Error> {
    reserve_slot::<A, C>(tx, slot, model, key, prompt, instructions, deadline, None).await
}

pub async fn reserve_plan_stage<A: TaskAuthorizer, C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: Model, key: String, prompt: String,
    instructions: String, deadline: Duration, stage: PlanStage,
) -> Result<Result<Submission, String>, Error> {
    // Task admission proves the authorized graph or recovery splice. This
    // layer independently accepts only the qualified plain text wire profiles.
    if !supports_flat_plan(&model) {
        return Ok(Err("the model cannot run a plain standalone PLAN stage".into()));
    }
    reserve_slot::<A, C>(tx, slot, model, key, prompt, instructions, deadline, Some(stage)).await
}

async fn reserve_slot<A: TaskAuthorizer, C: ConversationAuthorizer>(
    tx: &mut Tx<'_>, slot: &Slot<'_>, model: Model, key: String, prompt: String,
    instructions: String, deadline: Duration, stage: Option<PlanStage>,
) -> Result<Result<Submission, String>, Error> {
    if key.is_empty() {
        return Ok(Err("invalid provider API credential".into()));
    }
    let wire = model.wire;
    let credential = match wire {
        Wire::AnthropicMessages => key,
        _ => format!("Bearer {key}"),
    };
    let Ok(mut authorization) = header::HeaderValue::from_str(&credential) else {
        return Ok(Err("invalid provider API credential".into()));
    };
    authorization.set_sensitive(true);
    let effort = model.reasoning_effort.as_deref();
    let body = match wire {
        Wire::OpenAiResponses | Wire::OpenAiReasoning =>
            standalone_openai_body(model.name.clone(), prompt.clone(), instructions.clone(), effort),
        Wire::OpenRouterResponses => {
            if stage.is_some() || !openrouter::qualified(&model.name, effort) {
                return Ok(Err("The OpenRouter model is not qualified for this standalone Task stage.".into()));
            }
            let history = json!([
                {"role":"system", "content":instructions}, {"role":"user", "content":prompt},
            ]);
            let Some(body) = openrouter::body(&history, &instructions) else {
                return Ok(Err("The standalone OpenRouter text request is unavailable.".into()));
            };
            body
        }
        Wire::OpenRouterToolSet => return Ok(Err("These OpenRouter tool slots are only qualified for standalone Conversation.".into())),
        Wire::DeepSeekChat => standalone_chat::body(model.name.clone(), prompt.clone(), instructions.clone(), effort),
        Wire::DeepSeekTextChat => return Ok(Err("This DeepSeek Chat receipt is only qualified for standalone text conversations.".into())),
        Wire::AnthropicMessages => standalone_anthropic::body(model.name.clone(), prompt.clone(), instructions.clone()),
        Wire::AnthropicChat => return Ok(Err("Anthropic Chat is only qualified for standalone Voice.".into())),
        Wire::GeminiChat => standalone_gemini::body(model.name.clone(), prompt.clone(), instructions.clone()),
        Wire::HuggingFaceVoice => return Ok(Err("Hugging Face Responses is only qualified for standalone Voice.".into())),
        Wire::PerplexityVoice => return Ok(Err("Perplexity Responses is only qualified for standalone Voice.".into())),
        Wire::MistralVoice => return Ok(Err("Mistral Chat is only qualified for standalone Voice.".into())),
    };
    let outcome = reserve_standalone_task::<A,C>(
        tx, slot.run.to_owned(), model.provider, model.id, model.code, model.reasoning_effort.clone(),
        json!({
            "task_id": slot.task, "task_attempt_id": slot.attempt, "agent_id": slot.agent,
            "agent_run_id": slot.run, "llm_id": model.id, "purpose": stage.map_or(PURPOSE, PlanStage::purpose),
            "provider_code": wire.catalog(), "provider_name": model.provider_name,
            "requested_model": model.name, "effective_model": model.name,
            "reasoning_effort": effort,
            "prompt": prompt, "system_prompt": instructions, "request_messages": body[wire.messages()],
            "correlation_ref": SOURCE, "stream": true, "is_subscription": false,
        }),
    ).await?;
    if outcome["state"] != "admitted" {
        return Ok(Err(outcome["state"].as_str().unwrap_or("provider_denied").to_owned()));
    }
    Ok(Ok(Submission { endpoint: model.endpoint, authorization, body, wire, reasoning_effort: model.reasoning_effort,
        model: model.name, rates: model.rates, deadline }))
}

pub struct Completed(Trace, Option<Candidate>, bool);
type ReceiptDecoder = fn(&[u8]) -> Result<(String, Value), &'static str>;

impl Submission {
    pub(crate) fn applied_reasoning_effort(&self) -> Option<&str> {
        self.reasoning_effort.as_deref()
    }

    pub(crate) fn with_conversation_tool(mut self, definition: &Value) -> Option<Self> {
        let name = GatewayFunction::name(&definition["name"])?;
        let description = definition["description"].as_str()?;
        if definition["inputSchema"]["type"] != "object" || description.contains('\0') { return None; }
        self.body["tools"] = json!([{"type":"function","name":name,"description":description,
            "parameters":definition["inputSchema"],"strict":false}]);
        self.body["parallel_tool_calls"] = json!(false);
        Some(self)
    }

    pub(crate) fn with_anthropic_conversation_read(mut self, definition: &Value) -> Option<Self> {
        if !matches!(self.wire, Wire::AnthropicChat) { return None; }
        let name = GatewayFunction::name(&definition["name"])?;
        let description = definition["description"].as_str()?;
        if definition["inputSchema"]["type"] != "object" || description.contains('\0') { return None; }
        self.body["tools"] = json!([{"type":"function","function":{"name":name,"description":description,
            "parameters":definition["inputSchema"]}}]);
        Some(self)
    }

    fn declared_conversation_function(&self) -> Option<&str> {
        match self.wire {
            Wire::AnthropicChat => self.body["tools"][0]["function"]["name"].as_str(),
            _ => self.body["tools"][0]["name"].as_str(),
        }
    }

    /// Dropping the future drops this request's own HTTP/1 connection, including
    /// a response still waiting for its headers. There is no detached reader
    /// or shared/reusable connection. This does not certify remote cancellation.
    async fn receive(&self, decode: Option<ReceiptDecoder>) -> Result<(String, Value), &'static str> {
        let client = Client::builder()
            .http1_only()
            .pool_max_idle_per_host(0)
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(self.deadline)
            .retry(reqwest::retry::never())
            .build().map_err(|_| "could not initialize standalone Responses client")?;
        let request = client.post(&self.endpoint)
            .header(header::CONNECTION, "close")
            .header(header::ACCEPT, "text/event-stream");
        let request = match self.wire {
            Wire::AnthropicMessages => request.header("x-api-key", self.authorization.clone())
                .header("anthropic-version", standalone_anthropic::VERSION),
            _ => request.header(header::AUTHORIZATION, self.authorization.clone()),
        };
        let mut response = request.json(&self.body)
            .send().await.map_err(|_| "standalone Responses request failed")?;
        let is_stream = response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/event-stream"));
        // Only a positively received HTTP status can open this secondary.
        // A timeout, disconnect or failed SSE parse never produces this marker.
        if matches!(self.wire, Wire::MistralVoice) && response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE
            && !is_stream {
            return Err(VOICE_MISTRAL_503);
        }
        if !response.status().is_success() || !is_stream {
            return Err("provider did not accept the standalone Responses stream");
        }
        let mut stream = Vec::new();
        while let Some(data) = response.chunk().await.map_err(|_| "standalone Responses stream failed")? {
            if data.len() > LIMIT.saturating_sub(stream.len()) {
                return Err("standalone Responses stream exceeded its bound");
            }
            stream.extend_from_slice(&data);
        }
        if let Some(decode) = decode {
            return decode(&stream);
        }
        match self.wire {
            Wire::OpenAiResponses => match self.body["tools"][0]["name"].as_str() {
                Some(tool) => complete_serial_tool_sse(&stream, tool),
                None => complete_tool_free_sse(&stream),
            },
            Wire::OpenAiReasoning => complete_standalone_reasoning_sse(&stream,
                self.reasoning_effort.as_deref().ok_or("missing admitted Responses effort")?),
            Wire::OpenRouterResponses if self.declared_conversation_function() == Some(openrouter_documentation_read::TOOL) =>
                openrouter_documentation_read::receipt(&stream),
            Wire::OpenRouterResponses => openrouter::receipt(&stream),
            Wire::OpenRouterToolSet => openrouter_tool_set::receipt(&stream, &self.body["tools"]),
            Wire::DeepSeekChat => standalone_chat::receipt(&stream, self.reasoning_effort.is_some()),
            Wire::DeepSeekTextChat => standalone_chat::deepseek_text_receipt(&stream, &self.model),
            Wire::AnthropicMessages => standalone_anthropic::receipt(&stream),
            Wire::AnthropicChat => match self.declared_conversation_function() {
                Some(tool) => conversation_anthropic_tool::receipt(&stream, &self.model, tool),
                None => standalone_chat::compatible_receipt(&stream, &self.model, standalone_chat::anthropic_compat_usage),
            },
            Wire::GeminiChat => standalone_gemini::receipt(&stream),
            Wire::HuggingFaceVoice => complete_huggingface_voice_sse(&stream, &self.model),
            Wire::PerplexityVoice => perplexity_voice::receipt(&stream, &self.model),
            Wire::MistralVoice => mistral_voice::receipt(&stream),
        }
    }

    /// Called only after the physical reservation commits. Requests never retry.
    pub async fn send(self) -> Completed {
        self.send_with_decoder(None).await
    }

    async fn send_with_decoder(self, decode: Option<ReceiptDecoder>) -> Completed {
        let response = self.receive(decode).await;
        let mut trace = Trace {
            response_text: String::new(), reasoning: String::new(), tool_calls: Vec::new(),
            finish_reason: None, upstream_request_id: None, first_token_at: None,
            raw_response: None, error: None, effective_model: None,
        };
        let mut candidate = None;
        match response {
            Ok((text, terminal)) if terminal["id"].as_str().is_some_and(|id| {
                !id.is_empty() && id.len() <= 300 && !id.contains('\0')
            }) => {
                trace.response_text = text.replace('\0', "");
                trace.finish_reason = Some(self.wire.finish_reason().into());
                trace.upstream_request_id = terminal["id"].as_str().map(str::to_owned);
                let declared = if matches!(self.wire, Wire::OpenRouterToolSet) {
                    terminal["output"].as_array().and_then(|items| items.last())
                        .and_then(|item| item["name"].as_str())
                        .filter(|name| openrouter_tool_set::offered(&self.body["tools"], name).is_some())
                } else { self.declared_conversation_function() };
                if let Some(function) = declared
                    .and_then(|name| GatewayFunction::completed(terminal["output"].as_array()?.last()?, name))
                {
                    if function.arguments.to_string().contains("\\u0000") {
                        trace.error = Some("The provider returned an unsupported function argument.".into());
                    } else {
                        trace.tool_calls.push(json!({"id":function.call_id,"item_id":function.item_id,
                            "name":function.name,"type":"function","arguments":function.arguments,"status":"requested"})
                            .as_object().cloned().expect("tool call object"));
                        trace.finish_reason = Some("tool_calls".into());
                    }
                }
                candidate = Some(accounting(self.wire, terminal["usage"].clone(), self.rates));
            }
            Err(VOICE_MISTRAL_503) if matches!(self.wire, Wire::MistralVoice) => {
                trace.finish_reason = Some(VOICE_MISTRAL_503.into());
                trace.error = Some("Mistral declined the Voice request with HTTP 503.".into());
            }
            _ => trace.error = Some("The provider did not return a usable, complete standalone Task receipt.".into()),
        }
        trace.effective_model = Some(self.model);
        Completed(trace, candidate, false)
    }
}

impl Completed {
    pub fn voice_primary_refused(&self) -> bool {
        self.0.finish_reason.as_deref() == Some(VOICE_MISTRAL_503)
    }

    /// Only private Recall transport invokes this guard. A legitimate short
    /// answer may use a recalled fact, but the technical capsule itself is
    /// not a provider result to publish or store as text/tool evidence.
    pub(crate) fn reject_private_turn_echo(&mut self) {
        let trace = &mut self.0;
        let echoed = [
            Some(trace.response_text.as_str()), Some(trace.reasoning.as_str()),
            trace.raw_response.as_deref(), trace.error.as_deref(), trace.upstream_request_id.as_deref(),
        ].into_iter().flatten().any(private_turn_marker) ||
            trace.tool_calls.iter().any(|tool| tool.iter().any(|(key,value)| {
                private_turn_marker(key) || private_turn_json(value)
            }));
        if !echoed { return; }
        trace.response_text.clear();
        trace.reasoning.clear();
        trace.tool_calls.clear();
        trace.raw_response = None;
        if trace.upstream_request_id.as_deref().is_some_and(private_turn_marker) {
            trace.upstream_request_id = None;
        }
        trace.finish_reason = Some(PRIVATE_TURN_ECHO.into());
        trace.error = Some("The provider echoed the private turn envelope.".into());
    }

    pub(crate) async fn record_conversation(
        mut self, tx: &mut Tx<'_>, settings: &Settings, call_id: String,
    ) -> Result<(), String> {
        if self.0.error.is_some() && self.0.finish_reason.as_deref() != Some(PRIVATE_TURN_ECHO) {
            self.0.error = Some("The provider did not return a usable, complete Conversation receipt.".into());
        }
        settle_standalone_call(tx, settings, call_id, self.0, self.1, self.2).await
    }

    pub fn ambiguous() -> Self {
        Self(Trace {
            response_text: String::new(), reasoning: String::new(), tool_calls: Vec::new(),
            finish_reason: None, upstream_request_id: None, first_token_at: None, raw_response: None,
            error: Some("Standalone Task submission lost its receipt and cannot be replayed.".into()),
            effective_model: None,
        }, None, false)
    }

    /// Constructed only after dropping a live locally-owned transport.
    pub fn interrupted() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("manual_call_recovery".into());
        result.0.error = Some("The standalone provider transport was interrupted locally.".into());
        result.2 = true;
        result
    }

    /// Archive uses the same physical ledger and releases the provider permit,
    /// but is not a request to recover or resume the old Task.
    pub fn archived_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_archive".into());
        result.0.error = Some("LLM trace stopped because its Task was deleted.".into());
        result.2 = true;
        result
    }

    pub fn paused_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_pause".into());
        result.0.error = Some("The standalone provider transport closed locally for a Task pause.".into());
        result.2 = true;
        result
    }

    /// Cancel settles the same provider slot without authorizing a retry.
    pub fn cancelled_task_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_cancel".into());
        result.0.error = Some("The standalone provider transport closed locally for a Task cancellation.".into());
        result.2 = true;
        result
    }

    /// Only the worker dropping the local request can construct this receipt.
    pub fn revoked_plan_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_plan_lease_ended".into());
        result.0.error = Some("The standalone PLAN transport closed after its execution authority ended.".into());
        result.2 = true;
        result
    }

    /// Receipt of local transport closure, separate from revoking the Task lease.
    pub fn forced_task_transport_stop() -> Self {
        let mut result = Self::ambiguous();
        result.0.finish_reason = Some("task_force_terminate".into());
        result.0.error = Some("The standalone provider transport closed locally after forced Task termination.".into());
        result.2 = true;
        result
    }

    pub async fn record<W: FailureWriter>(
        self, tx: &mut Tx<'_>, settings: &Settings, call_id: String,
    ) -> Result<(), String> {
        settle_standalone_task::<W>(tx, settings, call_id, self.0, self.1, self.2).await
    }
}

const PRIVATE_TURN_ECHO: &str = "private_context_echo";

fn private_turn_marker(value: &str) -> bool {
    ["<", "\\u003c", "\\u003C"].into_iter().any(|open| {
        ["galaris_turn_context", "long_term_memory_context"].into_iter().any(|tag| {
            // Opening tags may have attributes; the terminator must still
            // name a reserved boundary, not a quoted recalled fact.
            value.match_indices(open).any(|(index, token)| {
                let tail = &value[index+token.len()..];
                tail.strip_prefix('/').unwrap_or(tail).strip_prefix(tag)
                    .is_some_and(|suffix| suffix.chars().next().is_some_and(|ch| ch == '>' || ch.is_ascii_whitespace())
                        || suffix.starts_with("\\u003e") || suffix.starts_with("\\u003E"))
            })
        })
    })
}

fn private_turn_json(value: &Value) -> bool {
    match value {
        Value::String(value) => private_turn_marker(value),
        Value::Array(values) => values.iter().any(private_turn_json),
        Value::Object(object) => object.iter().any(|(key,value)| private_turn_marker(key) || private_turn_json(value)),
        _ => false,
    }
}

#[cfg(test)]
mod private_turn_tests {
    use super::*;

    fn completed(text: &str) -> Completed {
        let mut result = Completed::ambiguous();
        result.0.response_text = text.into();
        result.0.finish_reason = Some("stop".into());
        result.0.error = None;
        result.0.upstream_request_id = Some("synthetic-provider-receipt".into());
        result.1 = Some(account_openrouter_usage(
            json!({"input_tokens":20,"output_tokens":5,"cost":0.001}), [None;3],
        ));
        result
    }

    #[test]
    fn private_turn_echo_never_settles_as_text_or_tool_evidence_but_retains_cost() {
        let text = completed("Echo: <galaris_turn_context>synthetic capsule</galaris_turn_context>");
        let mut tool = completed("");
        tool.0.tool_calls.push(json!({
            "arguments":{"path":r"\u003clong_term_memory_context version=1\u003e"}, "type":"function",
        }).as_object().unwrap().clone());
        let mut raw = completed("");
        raw.0.raw_response = Some(r"\u003Cgalaris_turn_context\u003E".into());
        for mut outcome in [text, tool, raw] {
            outcome.reject_private_turn_echo();
            assert!(outcome.0.response_text.is_empty());
            assert!(outcome.0.reasoning.is_empty());
            assert!(outcome.0.tool_calls.is_empty());
            assert!(outcome.0.raw_response.is_none());
            assert_eq!(outcome.0.finish_reason.as_deref(), Some(PRIVATE_TURN_ECHO));
            assert_eq!(outcome.0.error.as_deref(), Some("The provider echoed the private turn envelope."));
            assert_eq!(outcome.0.upstream_request_id.as_deref(), Some("synthetic-provider-receipt"));
            assert_eq!(outcome.1.unwrap().inference_cost, 0.001);
        }

        let mut text = completed("Your address is 8 Synthetic Lane.");
        text.reject_private_turn_echo();
        assert_eq!(text.0.response_text, "Your address is 8 Synthetic Lane.");
        assert!(text.0.error.is_none());
    }
}

pub(super) fn account_openai_usage(raw: Value, rates: [Option<f64>; 3]) -> Candidate {
    accounting(Wire::OpenAiResponses, raw, rates)
}

pub(super) fn account_openrouter_usage(raw: Value, rates: [Option<f64>; 3]) -> Candidate {
    accounting(Wire::OpenRouterResponses, openrouter::normalize_usage(&raw), rates)
}

pub(super) fn account_anthropic_usage(raw: Value, rates: [Option<f64>; 3]) -> Candidate {
    accounting(Wire::AnthropicMessages, raw, rates)
}

fn accounting(wire: Wire, raw: Value, rates: [Option<f64>;3]) -> Candidate {
    let mut usage = raw.as_object().cloned().unwrap_or_default();
    let count = |value: &Value| value.as_i64().filter(|n| (0..=i64::from(i32::MAX)).contains(n));
    let input = count(&raw["input_tokens"]);
    let output = count(&raw["output_tokens"]);
    let cache = count(&raw["input_tokens_details"]["cached_tokens"]).unwrap_or(0);
    let cache_write = match wire {
        Wire::AnthropicMessages | Wire::AnthropicChat | Wire::OpenRouterResponses | Wire::OpenRouterToolSet | Wire::PerplexityVoice =>
            count(&raw["input_tokens_details"]["cache_write_tokens"]).unwrap_or(0),
        _ => 0,
    };
    let reasoning = count(&raw["output_tokens_details"]["reasoning_tokens"]).unwrap_or(0);
    let total = count(&raw["total_tokens"]).unwrap_or_else(||
        (input.unwrap_or(0) + output.unwrap_or(0)).min(i64::from(i32::MAX)));
    let counters = json!({"input_tokens": input.unwrap_or(0), "output_tokens": output.unwrap_or(0),
        "total_tokens": total, "cache_read_tokens": cache, "cache_write_tokens": cache_write, "reasoning_tokens": reasoning});
    let amount = |value: f64| value.is_finite() && value >= 0.0;
    let known = rates.into_iter().flatten().all(amount);
    let estimate = match (rates, input, output) {
        ([Some(unit), cached, Some(end_unit)], Some(input), Some(output)) if known
            && !(matches!(wire, Wire::PerplexityVoice) && cache_write > 0) => {
            // Like the shared configured pricing contract, writes use the input rate.
            // Perplexity cache writes have a separate rate, so use only its reported cost.
            let value = (((input - cache - cache_write).max(0) as f64) * unit
                + (cache_write as f64) * unit + (cache as f64) * cached.unwrap_or(unit)
                + (output as f64) * end_unit) / 1_000_000.0;
            amount(value).then_some(value)
        }
        _ => None,
    };
    let reported = raw["cost"].as_f64().filter(|n| amount(*n));
    let evidence = if let Some(inference_cost) = reported {
        json!({"version":"llm-cost/v1", "currency":"USD", "source":"provider", "reported_inference_cost":inference_cost})
    } else if estimate.is_some() {
        json!({"version":"llm-cost/v1", "currency":"USD", "source":"pricing",
            "input_rate":rates[0], "cached_input_rate":rates[1], "output_rate":rates[2],
            "counters":counters, "input_includes_cache":true})
    } else {
        json!({"version":"llm-cost/v1", "currency":"USD", "source":"unknown"})
    };
    usage.insert("_galaris_cost".into(), evidence);
    let mut usage = Value::Object(usage);
    galaris_database::sanitize_jsonb(&mut usage);
    Candidate { usage: usage.as_object().cloned().unwrap_or_default(), counters: counters.as_object().cloned().unwrap_or_default(),
        inference_cost: reported.or(estimate).unwrap_or_default(), estimated: reported.is_none() }
}
