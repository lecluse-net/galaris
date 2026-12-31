use rig_core::completion::CompletionResponse;
use serde_json::Value;

use super::{RigProtocol, reported_cost};
use crate::app::inference::contracts::{Usage, UsageQuality};

struct Counts {
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
}

/// A provider can report usage before its terminal frame. Rig retains that
/// frame's counters in the reassembled document, but only normalizes usage
/// when its decoder has a provider end. Keep only the known numeric fields.
pub(super) fn read(protocol: RigProtocol, partial: &CompletionResponse) -> Option<Usage> {
    let raw = partial.raw.get("usage").filter(|usage| usage.is_object())?;
    let count = |path| raw.pointer(path).and_then(token_count);
    let counts = match protocol {
        RigProtocol::OpenAiChat
        | RigProtocol::Compatible {
            responses: false, ..
        } => {
            let output = count("/completion_tokens");
            let input = count("/prompt_tokens").map(|prompt| {
                let audio = count("/prompt_tokens_details/audio_tokens").unwrap_or(0);
                let with_audio = prompt.saturating_add(audio);
                if audio != 0
                    && Some(with_audio.saturating_add(output.unwrap_or(0)))
                        == count("/total_tokens")
                {
                    with_audio
                } else {
                    prompt
                }
            });
            let reliable_reasoning = match protocol {
                RigProtocol::Compatible { dialect, .. } => dialect.quirks.reliable_reasoning_count,
                _ => true,
            };
            Counts {
                input,
                output,
                cache_read: count("/prompt_tokens_details/cached_tokens")
                    .or_else(|| count("/num_cached_tokens"))
                    .or_else(|| count("/prompt_cache_hit_tokens")),
                cache_write: count("/prompt_tokens_details/cache_write_tokens"),
                reasoning: count("/completion_tokens_details/reasoning_tokens")
                    .filter(|_| reliable_reasoning),
            }
        }
        RigProtocol::OpenAiResponses
        | RigProtocol::Codex { .. }
        | RigProtocol::Compatible {
            responses: true, ..
        } => Counts {
            input: count("/input_tokens"),
            output: count("/output_tokens"),
            cache_read: count("/input_tokens_details/cached_tokens"),
            cache_write: count("/input_tokens_details/cache_write_tokens"),
            reasoning: count("/output_tokens_details/reasoning_tokens"),
        },
        RigProtocol::Anthropic => {
            let cache_read = count("/cache_read_input_tokens");
            let cache_write = count("/cache_creation_input_tokens");
            Counts {
                input: count("/input_tokens").map(|input| {
                    input
                        .saturating_add(cache_read.unwrap_or(0))
                        .saturating_add(cache_write.unwrap_or(0))
                }),
                output: count("/output_tokens"),
                cache_read,
                cache_write,
                reasoning: count("/output_tokens_details/thinking_tokens"),
            }
        }
        RigProtocol::ManagedChat(_) => return None,
    };
    let token_quality = match (counts.input, counts.output) {
        (Some(_), Some(_)) => UsageQuality::Exact,
        _ if [
            counts.input,
            counts.output,
            counts.cache_read,
            counts.cache_write,
            counts.reasoning,
        ]
        .iter()
        .any(Option::is_some) =>
        {
            UsageQuality::Partial
        }
        _ => UsageQuality::Unknown,
    };
    let cost = reported_cost(partial);
    if token_quality == UsageQuality::Unknown && cost.is_none() {
        return None;
    }
    Some(Usage {
        input_tokens: counts.input.unwrap_or_default(),
        output_tokens: counts.output.unwrap_or_default(),
        cache_read_tokens: counts.cache_read.unwrap_or_default(),
        cache_write_tokens: counts.cache_write.unwrap_or_default(),
        reasoning_tokens: counts.reasoning.unwrap_or_default(),
        requests: 1,
        token_quality,
        cost: cost.unwrap_or_default(),
        cost_quality: if cost.is_some() {
            UsageQuality::Exact
        } else {
            UsageQuality::Unknown
        },
        ..Usage::default()
    })
}

fn token_count(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}
