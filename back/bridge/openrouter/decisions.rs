use std::{error::Error, fmt};

use reqwest::{StatusCode, header};
use rig_reqwest::ReqwestClient;
use serde::Serialize;
use url::Url;

use crate::app::harness::decision::{
    DecisionQuestions, DecisionRequest, DecisionUsage, DecisionValidationError,
    ProviderDecisionResponse,
};

const MAX_RESPONSE_BYTES: usize = 2_000_000;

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
    ResponseTooLarge,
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
            Self::Unavailable(DecisionFailure::ResponseTooLarge) => {
                formatter.write_str("Decision provider response exceeds the size limit.")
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
    model: &'a str,
    state: String,
    questions: &'a DecisionQuestions,
}

/// One physical decision using the application’s shared Rig transport and
/// the endpoint and credential already selected and authorized by the caller.
pub(crate) async fn decide(
    transport: &ReqwestClient,
    base_url: &str,
    api_key: &str,
    request: DecisionRequest<'_>,
) -> Result<ProviderDecisionResponse, DecisionError> {
    request.validate().map_err(DecisionError::InvalidRequest)?;
    let url = decision_endpoint(base_url)?;
    let client = transport.inner().ok_or(DecisionError::Configuration(
        "Could not initialize decision provider transport.",
    ))?;
    let body = serde_json::to_vec(&WireRequest {
        model: request.model,
        state: format!("{}\n\n{}", request.system_prompt, request.prompt),
        questions: request.questions,
    })
    .map_err(|_| DecisionError::Configuration("Could not encode the decision request."))?;
    let mut outbound = client
        .post(url)
        .bearer_auth(api_key)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body);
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
        if chunk.len() > MAX_RESPONSE_BYTES - response_body.len() {
            return Err(DecisionError::Unavailable(
                DecisionFailure::ResponseTooLarge,
            ));
        }
        response_body.extend_from_slice(&chunk);
    }
    let reply: ProviderDecisionResponse = serde_json::from_slice(&response_body)
        .map_err(|_| DecisionError::Unavailable(DecisionFailure::InvalidResponse))?;
    reply
        .validate_wire()
        .map_err(|_| DecisionError::Unavailable(DecisionFailure::InvalidResponse))?;
    if let Err(reason) = reply.validate_questions(request.questions) {
        let evidence = DecisionEvidence {
            usage: reply.usage,
            effective_model: Some(reply.model).filter(|model| valid_identifier(model)),
            upstream_request_id: reply.id.filter(|id| valid_identifier(id)),
        };
        return Err(DecisionError::Unavailable(
            DecisionFailure::InvalidDecision { reason, evidence },
        ));
    }
    Ok(reply)
}

fn valid_identifier(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= 300 && !value.chars().any(char::is_control)
}

pub(crate) fn decision_endpoint(base_url: &str) -> Result<Url, DecisionError> {
    let mut url = Url::parse(base_url)
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        })
        .ok_or(DecisionError::Configuration(
            "Invalid decision provider endpoint.",
        ))?;
    let path = url.path().trim_end_matches('/');
    let base = path.strip_suffix("/v1").unwrap_or(path);
    url.set_path(&format!("{base}/alpha/decisions"));
    Ok(url)
}

#[cfg(test)]
mod tests;
