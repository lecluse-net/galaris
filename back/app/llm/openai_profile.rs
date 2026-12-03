//! OpenAI wire capabilities used by native inference and the request gateway.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;

use crate::provider_wire_profile::WireProfile;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    model: String,
    #[serde(default)]
    codex: bool,
}

#[derive(Clone, Copy, Default)]
struct Reasoning {
    default_on: bool,
    can_disable: bool,
    context: bool,
    mode: bool,
}

// Match known names most-specific-first, including the dated snapshots of a
// family. Unknown deployments retain their normal, non-reasoning wire defaults.
fn reasoning(model: &str) -> Option<Reasoning> {
    let mandatory = Reasoning {
        default_on: true,
        ..Reasoning::default()
    };
    let optional = Reasoning {
        can_disable: true,
        ..Reasoning::default()
    };
    let extended = Reasoning {
        context: true,
        mode: true,
        ..mandatory
    };
    let starts = |families: &[&str]| families.iter().any(|family| model.starts_with(family));
    if starts(&["gpt-6.2-astra", "gpt-6.2-sol", "gpt-6.1-sol", "gpt-6-astra"]) {
        return Some(extended);
    }
    if starts(&["gpt-6-sol", "gpt-6-luna", "gpt-5.6"]) {
        return Some(Reasoning {
            can_disable: true,
            ..extended
        });
    }
    if starts(&["gpt-5.5-pro", "gpt-5.4-pro"]) {
        return Some(Reasoning {
            context: true,
            ..mandatory
        });
    }
    if model.starts_with("gpt-5.5") {
        return Some(Reasoning {
            context: true,
            can_disable: true,
            ..mandatory
        });
    }
    if model.starts_with("gpt-5.4") {
        return Some(Reasoning {
            context: true,
            ..optional
        });
    }
    if starts(&[
        "gpt-5.3-chat",
        "gpt-5.2-chat",
        "gpt-5.2-pro",
        "gpt-5.1-chat",
        "gpt-5.1-codex",
    ]) {
        return Some(mandatory);
    }
    if starts(&["gpt-5.3", "gpt-5.2", "gpt-5.1"]) {
        return Some(optional);
    }
    if model.starts_with("gpt-5-chat") {
        return None;
    }
    starts(&["gpt-5", "o1", "o3", "o4"]).then_some(mandatory)
}

pub(crate) fn profile(model: &str, codex: bool) -> WireProfile {
    let capability = reasoning(model);
    let options = capability.unwrap_or_default();
    WireProfile {
        system_role: if model.starts_with("o1-mini") {
            "user"
        } else {
            "system"
        },
        supports_reasoning: capability.is_some(),
        reasoning_default: options.default_on,
        reasoning_can_be_disabled: options.can_disable,
        supports_reasoning_context: options.context,
        supports_reasoning_mode: options.mode,
        supports_encrypted_reasoning: capability.is_some(),
        unsupported_parameters: if codex {
            &["max_tokens", "temperature", "top_p"]
        } else {
            &[]
        },
        ..WireProfile::default()
    }
}

/// Native single-slot Tasks qualify one exact Responses model. Unlike the
/// generic parameter bridge, this lane never remaps or inherits an effort.
pub(crate) fn standalone_reasoning(model: &str, effort: &str) -> bool {
    model == "gpt-5.4"
        && profile(model, false).supports_reasoning
        && matches!(effort, "none" | "low" | "medium" | "high" | "xhigh")
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid OpenAI profile request")?;
    if request.model.is_empty() || request.model.chars().count() > 200 {
        return Err("invalid OpenAI model name");
    }
    send(
        output,
        serde_json::to_value(profile(&request.model, request.codex))
            .map_err(|_| "invalid OpenAI profile")?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_modes_respect_variants_and_unknown_models() {
        for (model, expected) in [
            ("gpt-4.1", [false, false, false, false, false]),
            ("opaque-deployment", [false, false, false, false, false]),
            ("gpt-5-chat-latest", [false, false, false, false, false]),
            ("gpt-5.3-codex", [true, false, true, false, false]),
            ("gpt-5.4-mini", [true, false, true, true, false]),
            ("gpt-5.4-pro-2026-03-05", [true, true, false, true, false]),
            ("gpt-5.6", [true, true, true, true, true]),
            ("gpt-6.2-astra", [true, true, false, true, true]),
            ("gpt-6.2-sol", [true, true, false, true, true]),
            ("o1-mini", [true, true, false, false, false]),
        ] {
            let p = profile(model, false);
            assert_eq!(
                [
                    p.supports_reasoning,
                    p.reasoning_default,
                    p.reasoning_can_be_disabled,
                    p.supports_reasoning_context,
                    p.supports_reasoning_mode
                ],
                expected,
                "{model}"
            );
        }
        assert_eq!(profile("o1-mini-2024-09-12", false).system_role, "user");
        assert_eq!(
            profile("gpt-5.4", true).unsupported_parameters,
            ["max_tokens", "temperature", "top_p"]
        );
    }
}
