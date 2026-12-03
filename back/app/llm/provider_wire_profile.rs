//! Wire capabilities for OpenAI-compatible provider endpoints.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub(crate) struct WireProfile {
    pub system_role: &'static str,
    pub thinking_tags: [&'static str; 2],
    pub supports_reasoning: bool,
    pub reasoning_default: bool,
    pub reasoning_can_be_disabled: bool,
    pub supports_reasoning_context: bool,
    pub supports_reasoning_mode: bool,
    pub supports_encrypted_reasoning: bool,
    pub supports_forced_tool_choice: bool,
    pub supports_strict_tool_definition: bool,
    pub unsupported_parameters: &'static [&'static str],
    pub chat_thinking_mode: &'static str,
    pub chat_thinking_field: &'static str,
    pub chat_thinking_requires_field: bool,
}

impl Default for WireProfile {
    fn default() -> Self {
        Self {
            system_role: "system",
            thinking_tags: ["<think>", "</think>"],
            supports_reasoning: false,
            reasoning_default: false,
            reasoning_can_be_disabled: false,
            supports_reasoning_context: false,
            supports_reasoning_mode: false,
            supports_encrypted_reasoning: false,
            supports_forced_tool_choice: true,
            supports_strict_tool_definition: true,
            unsupported_parameters: &[],
            chat_thinking_mode: "auto",
            chat_thinking_field: "",
            chat_thinking_requires_field: false,
        }
    }
}

#[derive(Serialize)]
struct DeepSeekProfile {
    wire: WireProfile,
    adjustable_thinking: bool,
    default_thinking: bool,
    forced_tools_when_reasoning: bool,
}

fn deepseek(model: &str) -> DeepSeekProfile {
    let reasoner = model == "deepseek-reasoner";
    let r1 = reasoner || model == "r1" || model.starts_with("deepseek-r1");
    let v4 = model.starts_with("deepseek-v4-");
    DeepSeekProfile {
        wire: WireProfile {
            reasoning_default: v4 || reasoner,
            supports_forced_tool_choice: !reasoner,
            chat_thinking_mode: "field",
            chat_thinking_field: "reasoning_content",
            chat_thinking_requires_field: true,
            ..WireProfile::default()
        },
        adjustable_thinking: v4,
        default_thinking: v4 || r1,
        forced_tools_when_reasoning: !v4,
    }
}

fn matches_family(model: &str, families: &[&str]) -> bool {
    families.iter().any(|name| model.starts_with(name))
}

fn anthropic_wire(model: &str) -> WireProfile {
    WireProfile {
        thinking_tags: ["<thinking>", "</thinking>"],
        reasoning_default: matches_family(
            model,
            &[
                "claude-fable-5",
                "claude-mythos-5",
                "claude-mythos-preview",
                "claude-opus-5",
                "claude-sonnet-5",
                "claude-haiku-5-5",
            ],
        ),
        supports_forced_tool_choice: !matches_family(
            model,
            &[
                "claude-fable-5-1",
                "claude-mythos-5-1",
                "claude-opus-5-5",
                "claude-sonnet-5-5",
            ],
        ),
        ..WireProfile::default()
    }
}

fn qwen_wire(model: &str) -> WireProfile {
    let restricted = model.starts_with("qwen-3-coder");
    WireProfile {
        supports_forced_tool_choice: !restricted,
        supports_strict_tool_definition: !restricted,
        ..WireProfile::default()
    }
}

fn grok_mini_can_disable(model: &str) -> bool {
    matches!(model, "grok-3-mini" | "grok-3-mini-fast")
}

fn openrouter(model: &str) -> Result<WireProfile, &'static str> {
    let (author, slug) = model
        .strip_prefix('~')
        .unwrap_or(model)
        .split_once('/')
        .ok_or("OpenRouter model name must include an upstream provider")?;
    let slug = slug.split_once(':').map_or(slug, |(core, _)| core);
    let mut profile = match author {
        "openai" => crate::openai_profile::profile(slug, false),
        "anthropic" => anthropic_wire(&slug.replace('.', "-")),
        "qwen" => qwen_wire(slug),
        "x-ai" if grok_mini_can_disable(slug) => WireProfile {
            reasoning_default: true,
            ..WireProfile::default()
        },
        _ => WireProfile::default(),
    };
    // The OpenRouter gateway, not the routed model, owns the name of the
    // reasoning field in its Chat Completions history.
    profile.chat_thinking_mode = "field";
    profile.chat_thinking_field = "reasoning";
    Ok(profile)
}

#[derive(Default, Serialize)]
struct EndpointProfile {
    wire: WireProfile,
    efforts: &'static [&'static str],
    high_effort_uses_default: bool,
    rejects_sampling: bool,
}

const GRADED: &[&str] = &["low", "medium", "high"];
const GRADED_OPTIONAL: &[&str] = &["none", "low", "medium", "high"];

fn endpoint_profile(provider: Provider, model: &str) -> EndpointProfile {
    let mut profile = EndpointProfile::default();
    match provider {
        Provider::Anthropic => {
            profile.rejects_sampling = matches_family(
                model,
                &[
                    "claude-fable-5",
                    "claude-mythos-5",
                    "claude-opus-4-7",
                    "claude-opus-4-8",
                    "claude-opus-5",
                    "claude-sonnet-5",
                    "claude-haiku-5-5",
                ],
            );
        }
        Provider::Gemini => {
            let pre_25 = model.contains("gemini-1")
                || (model.contains("gemini-2.") && !model.contains("gemini-2.5"))
                || model == "gemini-pro";
            if !pre_25 && !model.contains("gemma") && !model.contains("gemini-2.5-flash-image") {
                profile.efforts = if model.contains("pro") && !model.contains("flash") {
                    GRADED
                } else {
                    GRADED_OPTIONAL
                };
            }
        }
        Provider::Groq => {
            // The gateway's options preserve the submitted slug, while the
            // Responses family lookup accepts case-insensitive vendor names.
            if model.starts_with("openai/gpt-oss") {
                profile.efforts = GRADED;
            } else if model.starts_with("qwen/qwen3") {
                profile.efforts = &["none", "high"];
                profile.high_effort_uses_default = true;
            } else if matches_family(model, &["qwen-qwq", "deepseek-r1", "llama-4-maverick"]) {
                profile.efforts = &["high"];
                profile.high_effort_uses_default = true;
            }
            let normalized = model.to_ascii_lowercase();
            if let Some(slug) = normalized.strip_prefix("openai/") {
                profile.wire = crate::openai_profile::profile(slug, false);
            } else if normalized.starts_with("qwen") {
                profile.wire = qwen_wire(&normalized);
            }
        }
        Provider::Xai => {
            profile.wire.reasoning_default = grok_mini_can_disable(model);
            profile.wire.supports_encrypted_reasoning = true;
            profile.efforts = match model {
                "grok-4.3"
                | "grok-4.3-latest"
                | "grok-latest"
                | "grok-4-0709"
                | "grok-4-1-fast-reasoning"
                | "grok-4-1-fast-non-reasoning"
                | "grok-4-fast-reasoning"
                | "grok-4-fast-non-reasoning"
                | "grok-3" => GRADED_OPTIONAL,
                "grok-4.5" | "grok-4.5-latest" | "grok-4.6" | "grok-4.7" | "grok-build-latest" => {
                    GRADED
                }
                model if grok_mini_can_disable(model) => &["none", "low", "high"],
                model if model.starts_with("grok-3-mini") => &["low", "high"],
                _ => &[],
            };
        }
        Provider::Cerebras => {
            let model = model.to_ascii_lowercase();
            profile.efforts = if model.starts_with("gpt-oss") {
                GRADED
            } else if model.starts_with("zai") {
                &["none"]
            } else {
                &[]
            };
        }
        Provider::Cohere => {
            if model.contains("reasoning") {
                profile.efforts = &["none", "high"];
            }
        }
        Provider::Fireworks => {
            let model = model.to_ascii_lowercase();
            if let Some(slug) = model.strip_prefix("accounts/fireworks/models/") {
                profile.wire = qwen_wire(slug);
            }
        }
        Provider::DeepSeek | Provider::OpenRouter => unreachable!("dedicated projection above"),
    }
    profile
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    DeepSeek,
    OpenRouter,
    Anthropic,
    Gemini,
    Groq,
    Xai,
    Cerebras,
    Cohere,
    Fireworks,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    provider: Provider,
    model: String,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid provider profile request")?;
    if request.model.is_empty() || request.model.chars().count() > 200 {
        return Err("invalid provider model name");
    }
    let profile = match request.provider {
        Provider::DeepSeek => serde_json::to_value(deepseek(&request.model)),
        Provider::OpenRouter => serde_json::to_value(openrouter(&request.model)?),
        provider => serde_json::to_value(endpoint_profile(provider, &request.model)),
    };
    send(
        output,
        profile.map_err(|_| "invalid provider wire profile")?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_distinguishes_controllable_and_permanent_reasoning() {
        let v4 = deepseek("deepseek-v4-flash-0731");
        assert!(v4.adjustable_thinking && v4.default_thinking && !v4.forced_tools_when_reasoning);
        assert!(v4.wire.chat_thinking_requires_field);
        assert_eq!(v4.wire.chat_thinking_field, "reasoning_content");
        let reasoner = deepseek("deepseek-reasoner");
        assert!(reasoner.default_thinking && !reasoner.adjustable_thinking);
        assert!(!reasoner.wire.supports_forced_tool_choice);
        let r1 = deepseek("deepseek-r1-distill");
        assert!(r1.default_thinking && !r1.adjustable_thinking);
        assert!(!deepseek("opaque-deployment").default_thinking);
    }

    #[test]
    fn endpoint_controls_keep_vendor_specific_options() {
        assert!(endpoint_profile(Provider::Anthropic, "claude-opus-4-8").rejects_sampling);
        assert!(!endpoint_profile(Provider::Anthropic, "claude-sonnet-4-6").rejects_sampling);
        assert!(
            endpoint_profile(Provider::Gemini, "gemini-2.5-flash-image")
                .efforts
                .is_empty()
        );
        assert_eq!(
            endpoint_profile(Provider::Gemini, "gemini-2.5-pro").efforts,
            GRADED
        );
        let groq = endpoint_profile(Provider::Groq, "qwen/qwen3-32b");
        assert_eq!(groq.efforts, ["none", "high"]);
        assert!(groq.high_effort_uses_default);
        assert_eq!(
            endpoint_profile(Provider::Xai, "grok-latest").efforts,
            GRADED_OPTIONAL
        );
        assert_eq!(endpoint_profile(Provider::Xai, "grok-4.6").efforts, GRADED);
        assert!(
            !endpoint_profile(
                Provider::Fireworks,
                "accounts/fireworks/models/qwen-3-coder"
            )
            .wire
            .supports_strict_tool_definition
        );
    }

    #[test]
    fn openrouter_maps_qualified_slugs_but_keeps_its_own_chat_contract() {
        let openai = openrouter("~openai/o1-mini:free").unwrap();
        assert_eq!(openai.system_role, "user");
        assert_eq!(openai.chat_thinking_field, "reasoning");
        let claude = openrouter("~anthropic/claude-opus-5.5:exacto").unwrap();
        assert_eq!(claude.thinking_tags, ["<thinking>", "</thinking>"]);
        assert!(!claude.supports_forced_tool_choice);
        let qwen = openrouter("qwen/qwen-3-coder:free").unwrap();
        assert!(!qwen.supports_forced_tool_choice && !qwen.supports_strict_tool_definition);
        assert!(
            openrouter("opaque/o1-mini")
                .unwrap()
                .supports_forced_tool_choice
        );
        assert_eq!(openrouter("opaque/o1-mini").unwrap().system_role, "system");
        assert!(openrouter("unsupported-slug-format").is_err());
    }
}
