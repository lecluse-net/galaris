use super::{ApiError, StatusCode};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Offer {
    pub sdp: String,
    #[serde(default = "offer", rename = "type")]
    kind: String,
    #[serde(default = "language")]
    pub language: String,
}
fn offer() -> String {
    "offer".into()
}
fn language() -> String {
    "fr".into()
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid WebRTC request.")
}

impl Offer {
    pub fn validate(&self) -> Result<(), ApiError> {
        if self.kind != "offer" || self.sdp.trim().is_empty() {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Candidate {
    pub candidate: Option<String>,
    pub sdp_mid: Option<String>,
    pub sdp_m_line_index: Option<u16>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Candidates {
    Single(Candidate),
    Batch { candidates: Vec<Candidate> },
}

impl Candidates {
    pub fn validated(self) -> Result<Vec<Candidate>, ApiError> {
        let items = match self {
            Self::Single(item) => vec![item],
            Self::Batch { candidates } => candidates,
        };
        if items.iter().any(|item| {
                item.candidate.as_ref().is_some_and(|line| {
                        !line
                            .strip_prefix("candidate:")
                            .is_some_and(|v| !v.is_empty())
                            || line.contains(['\n', '\r'])
                        })
            })
        {
            return Err(invalid());
        }
        Ok(items)
    }
}

#[cfg(test)]
include!("../tests/calls/input/cases.rs");
