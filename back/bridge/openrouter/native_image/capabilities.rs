//! OpenRouter publishes per-endpoint sizing parameters for model authors
//! without a local pixel table. A tier alone never predicts a file's pixels.
use serde_json::{Value, json};
use url::Url;

use super::{model_parts, path};
use galaris_app_image::geometry::Pixels;
use crate::app::llm::provider_resources;

// The nominal long edge ranks the normalized tiers only. 8K exceeds
// the image decoder's bounds for ordinary square and landscape outputs.
const TIERS: &[(&str, u32)] = &[
    ("512", 512),
    ("768", 768),
    ("1K", 1024),
    ("1.5K", 1536),
    ("2K", 2048),
    ("2.5K", 2560),
    ("3.5K", 3584),
    ("4K", 4096),
];

fn values(parameter: &Value) -> &[Value] {
    if parameter["type"] != "enum" {
        return &[];
    }
    parameter["values"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn ratio_distance(label: &str, requested: Pixels) -> Option<f64> {
    if label.len() > 16
        || !label
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b':'))
    {
        return None;
    }
    let (a, b) = label.split_once(':')?;
    let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
    if a <= 0.0 || b <= 0.0 {
        return None;
    }
    let relative = (a * f64::from(requested.height)) / (b * f64::from(requested.width));
    Some(relative.max(1.0 / relative))
}

struct Choice<'a> {
    tier: Option<(&'static str, u32)>,
    ratio: Option<(&'a str, f64)>,
}

fn choose(endpoints: &[Value], requested: Pixels, references: u64) -> Option<Choice<'_>> {
    let edge = requested.width.max(requested.height);
    let rank = |pixels: u32| (pixels < edge, pixels.abs_diff(edge));
    // Keep both fields on one endpoint. A union across providers could
    // manufacture a combination that none of them accepts.
    endpoints
        .iter()
        .filter_map(|endpoint| {
            let parameters = &endpoint["supported_parameters"];
            let limits = &parameters["input_references"];
            if limits["min"].as_u64().is_some_and(|min| references < min)
                || limits["max"].as_u64().is_some_and(|max| references > max)
            {
                return None;
            }
            let resolutions = values(&parameters["resolution"]);
            let tier = TIERS
                .iter()
                .copied()
                .filter(|(tier, _)| resolutions.iter().any(|value| value == tier))
                .min_by_key(|&(_, pixels)| rank(pixels));
            let ratio = values(&parameters["aspect_ratio"])
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|label| Some((label, ratio_distance(label, requested)?)))
                .min_by(|a, b| a.1.total_cmp(&b.1));
            (tier.is_some() || ratio.is_some()).then_some(Choice { tier, ratio })
        })
        .min_by(|a, b| {
            let resolution =
                |choice: &Choice<'_>| rank(choice.tier.map_or(0, |(_, pixels)| pixels));
            let distance = |choice: &Choice<'_>| choice.ratio.map_or(f64::INFINITY, |(_, d)| d);
            resolution(a)
                .cmp(&resolution(b))
                .then_with(|| distance(a).total_cmp(&distance(b)))
        })
}

pub async fn apply_advertised_size(
    client: &reqwest::Client,
    endpoint: &Url,
    credential: &str,
    requested: Pixels,
    payload: &mut Value,
) {
    let Some((author, model)) = payload["model"].as_str().and_then(model_parts) else {
        return;
    };
    let Ok(url) = path(endpoint.clone(), &["models", author, model, "endpoints"]) else {
        return;
    };
    // Only the configured origin receives the key. Send no prompt, input
    // bytes or other user data to this optional catalogue request.
    let request = crate::core::http::control_request(client.get(url).bearer_auth(credential), 3);
    let Ok(data) = provider_resources::request_json(request).await else {
        return;
    };
    if data["id"] != format!("{author}/{model}") {
        return;
    }
    let Some(endpoints) = data["endpoints"].as_array() else {
        return;
    };
    let references = payload["input_references"].as_array().map_or(0, Vec::len);
    let Some(choice) = choose(endpoints, requested, references as u64) else {
        return;
    };
    if let Some((tier, _)) = choice.tier {
        payload["resolution"] = json!(tier);
    }
    if let Some((ratio, _)) = choice.ratio {
        payload["aspect_ratio"] = json!(ratio);
    }
}

#[cfg(test)]
#[path = "../tests/native_image/capabilities/mod.rs"]
mod tests;
