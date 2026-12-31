//! Closed-choice HTTP decisions. OpenRouter and System One share the same wire contract.

use std::{error::Error, fmt};

use reqwest::{StatusCode, header};
use rig_reqwest::ReqwestClient;
use serde::Serialize;
use url::Url;

use crate::app::inference::decision::{
    DecisionQuestions, DecisionRequest, DecisionUsage, DecisionValidationError,
    ProviderDecisionResponse,
};
use crate::modules::Module;

pub(crate) const MODULE: Module = Module::new("bridge.systemone");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Protocol {
    OpenRouter,
    SystemOne,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DecisionError {
    InvalidRequest(DecisionValidationError),
    Configuration(&'static str),
    AccessDenied(StatusCode),
    Unavailable(DecisionFailure),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DecisionFailure {
    HttpStatus(StatusCode),
    Transport,
    InvalidResponse,
    InvalidDecision {
        reason: DecisionValidationError,
        evidence: DecisionEvidence,
    },
}

/// Accounting fields from a parsed response whose decision was rejected.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DecisionEvidence {
    pub usage: DecisionUsage,
    pub effective_model: Option<String>,
    pub upstream_request_id: Option<String>,
}

impl fmt::Display for DecisionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(error) => fmt::Display::fmt(error, formatter),
            Self::Configuration(detail) => formatter.write_str(detail),
            Self::AccessDenied(StatusCode::PAYMENT_REQUIRED) => {
                formatter.write_str("Decision provider budget is exhausted.")
            }
            Self::AccessDenied(_) => formatter.write_str("Decision provider refused access."),
            Self::Unavailable(DecisionFailure::HttpStatus(status)) => {
                write!(
                    formatter,
                    "Decision provider returned HTTP {}.",
                    status.as_u16()
                )
            }
            Self::Unavailable(DecisionFailure::Transport) => {
                formatter.write_str("Decision provider failed during transport.")
            }
            Self::Unavailable(DecisionFailure::InvalidResponse) => {
                formatter.write_str("Decision provider returned invalid response JSON.")
            }
            Self::Unavailable(DecisionFailure::InvalidDecision { reason, .. }) => {
                fmt::Display::fmt(reason, formatter)
            }
        }
    }
}

impl Error for DecisionError {}

#[derive(Serialize)]
struct WireRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    state: String,
    questions: &'a DecisionQuestions,
}

/// One physical decision using the application’s shared Rig transport and
/// the endpoint and credential already selected and authorized by the caller.
pub(crate) async fn decide(
    protocol: Protocol,
    transport: &ReqwestClient,
    base_url: &str,
    api_key: &str,
    request: DecisionRequest<'_>,
) -> Result<ProviderDecisionResponse, DecisionError> {
    request.validate().map_err(DecisionError::InvalidRequest)?;
    let url = decision_endpoint(protocol, base_url)?;
    let client = transport.inner().ok_or(DecisionError::Configuration(
        "Could not initialize decision provider transport.",
    ))?;
    let body = serde_json::to_vec(&WireRequest {
        // Only a connection test may rely on the server's default model.
        model: (protocol == Protocol::OpenRouter || !request.model.is_empty())
            .then_some(request.model),
        state: format!("{}\n\n{}", request.system_prompt, request.prompt),
        questions: request.questions,
    })
    .map_err(|_| DecisionError::Configuration("Could not encode the decision request."))?;
    let mut outbound = client
        .post(url)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body);
    if !api_key.is_empty() {
        outbound = outbound.bearer_auth(api_key);
    }
    if let Some(timeout) = request.timeout {
        outbound = outbound.timeout(timeout);
    }
    let outbound = outbound
        .build()
        .map_err(|_| DecisionError::Configuration("Invalid decision provider request."))?;
    let mut response = client
        .execute(outbound)
        .await
        .map_err(|_| DecisionError::Unavailable(DecisionFailure::Transport))?;
    let status = response.status();
    if matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::PAYMENT_REQUIRED | StatusCode::FORBIDDEN
    ) {
        return Err(DecisionError::AccessDenied(status));
    }
    if !status.is_success() {
        return Err(DecisionError::Unavailable(DecisionFailure::HttpStatus(
            status,
        )));
    }

    let mut response_body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| DecisionError::Unavailable(DecisionFailure::Transport))?
    {
        response_body
            .try_reserve(chunk.len())
            .map_err(|_| DecisionError::Unavailable(DecisionFailure::Transport))?;
        response_body.extend_from_slice(&chunk);
    }
    let invalid = |_| DecisionError::Unavailable(DecisionFailure::InvalidResponse);
    let mut data: serde_json::Value = serde_json::from_slice(&response_body).map_err(invalid)?;
    if protocol == Protocol::SystemOne {
            let usage = &data["usage"];
            let incomplete = usage["truncated"] == true
                || usage["state_tokens_dropped"]
                    .as_u64()
                    .is_some_and(|count| count > 0)
                || usage["truncated_questions"]
                    .as_array()
                    .is_some_and(|ids| !ids.is_empty())
                || usage["options"].as_object().is_some_and(|options| {
                    options.values().any(|row| {
                        matches!((row["distinct"].as_u64(), row["total"].as_u64()),
                        (Some(distinct), Some(total)) if distinct < total)
                    })
                });
            if incomplete {
                tracing::warn!("Decision provider reported incomplete input or merged options");
            }
    }
    if data["model"]
        .as_str()
        .is_none_or(|model| model.trim().is_empty() || model.contains('\0'))
    {
        if let Some(object) = data.as_object_mut() {
            object.insert("model".into(), request.model.into());
        }
    }
    if let Some(answers) = data
        .get_mut("answers")
        .and_then(serde_json::Value::as_object_mut)
    {
        answers.retain(|key, _| request.questions.contains_key(key));
    }
    let reply: ProviderDecisionResponse = serde_json::from_value(data).map_err(invalid)?;
    reply
        .validate_wire()
        .map_err(|_| DecisionError::Unavailable(DecisionFailure::InvalidResponse))?;
    let evidence = || DecisionEvidence {
        usage: reply.usage,
        effective_model: Some(&reply.model)
            .filter(|model| valid_identifier(model))
            .cloned(),
        upstream_request_id: reply.id.as_ref().filter(|id| valid_identifier(id)).cloned(),
    };
    if let Err(reason) = reply.validate_questions(request.questions) {
        return Err(DecisionError::Unavailable(
            DecisionFailure::InvalidDecision {
                reason,
                evidence: evidence(),
            },
        ));
    }
    Ok(reply)
}

fn valid_identifier(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= 300 && !value.chars().any(char::is_control)
}

pub(crate) fn decision_endpoint(protocol: Protocol, base_url: &str) -> Result<Url, DecisionError> {
    let mut url = Url::parse(base_url)
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .ok_or(DecisionError::Configuration(
            "Invalid decision provider endpoint.",
        ))?;
    let path = url.path().trim_end_matches('/');
    let path = match protocol {
        Protocol::OpenRouter => format!(
            "{}/alpha/decisions",
            path.strip_suffix("/v1").unwrap_or(path)
        ),
        Protocol::SystemOne => {
            let prefix = path
                .strip_suffix("/v1/systemone")
                .or_else(|| path.strip_suffix("/v1"))
                .unwrap_or(path);
            format!("{prefix}/v1/systemone")
        }
    };
    url.set_path(&path);
    url.set_fragment(None);
    Ok(url)
}

#[cfg(test)]
#[path = "tests/decision_tests.rs"]
mod decision_tests;

pub(crate) mod llm;
