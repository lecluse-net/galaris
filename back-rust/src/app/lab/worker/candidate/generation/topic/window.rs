//! Reproduce the portable Lab prior using only history before the marked message.
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};

fn timestamp(message: &Value) -> Option<i64> {
    message["timestamp"]
        .as_i64()
        .filter(|n| (1..=253_402_300_799).contains(n))
}

pub(super) fn prior(messages: &[Value], parameters: &Value) -> Value {
    let mut result = json!({
        "version":parameters["version"],"probability":parameters["fallback_probability"],
        "gap_seconds":null,"local_median_gap_seconds":null,"timestamp_quality":"no_previous_message"
    });
    let Some((current, history)) = messages.split_last() else {
        return result;
    };
    let Some(last) = history.last() else {
        return result;
    };
    let Some((now, before)) = timestamp(current).zip(timestamp(last)) else {
        result["timestamp_quality"] = json!("missing");
        return result;
    };
    if now < before {
        result["timestamp_quality"] = json!("non_monotonic");
        return result;
    }
    let gap = (now - before) as f64;
    let mut intervals: Vec<i64> = history
        .windows(2)
        .filter_map(|pair| Some(timestamp(&pair[1])? - timestamp(&pair[0])?))
        .filter(|gap| *gap > 0)
        .collect();
    intervals.sort_unstable();
    let mut logit = parameters["beta_0"].as_f64().unwrap_or(2.5)
        - parameters["beta_absolute"].as_f64().unwrap_or(0.75)
            * (gap
                / parameters["absolute_scale_seconds"]
                    .as_f64()
                    .unwrap_or(300.0))
            .ln_1p();
    let n = intervals.len();
    if n > 0 {
        let median = (intervals[(n - 1) / 2] + intervals[n / 2]) as f64 / 2.0;
        result["local_median_gap_seconds"] = json!(median);
        logit -= parameters["beta_relative"].as_f64().unwrap_or(0.6) * (gap / median).ln_1p();
    }
    let exp = (-logit.abs()).exp();
    result["probability"] = json!(if logit < 0.0 {
        exp / (1.0 + exp)
    } else {
        1.0 / (1.0 + exp)
    });
    result["gap_seconds"] = json!(gap);
    result["timestamp_quality"] = json!(if now == before {
        "coarse_zero_gap"
    } else {
        "observed"
    });
    result
}

#[derive(Serialize)]
struct Time {
    unix_seconds: i64,
    utc: String,
}

#[derive(Serialize)]
struct Line<'a> {
    index: usize,
    current_message: bool,
    role: &'static str,
    time: Option<Time>,
    text: &'a str,
    context_truncated: bool,
}

pub(super) fn render(messages: &[Value], budget: usize) -> Result<String, String> {
    let per_message = budget / messages.len().saturating_sub(1).max(1);
    let mut lines = Vec::with_capacity(messages.len());
    for (index, message) in messages.iter().enumerate() {
        let current_message = index + 1 == messages.len();
        let text = message["text"].as_str().ok_or(super::INVALID)?;
        let end = if current_message {
            text.len()
        } else {
            text.char_indices()
                .nth(per_message)
                .map_or(text.len(), |(end, _)| end)
        };
        let time = timestamp(message).and_then(|seconds| {
            Some(Time {
                unix_seconds: seconds,
                utc: DateTime::<Utc>::from_timestamp(seconds, 0)?.to_rfc3339(),
            })
        });
        lines.push(
            serde_json::to_string(&Line {
                index,
                current_message,
                role: if message["sender_is_ai"] == true {
                    "assistant"
                } else {
                    "user"
                },
                time,
                text: &text[..end],
                context_truncated: end != text.len(),
            })
            .map_err(|_| super::INVALID)?,
        );
    }
    Ok(lines.join("\n"))
}
