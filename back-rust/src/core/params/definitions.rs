use std::sync::OnceLock;

use axum::http::Uri;
use fernet::Fernet;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

pub(crate) const WORK_ROOT_MAX_TOKENS: &str = "WORK_ROOT_MAX_TOKENS";
pub(crate) const WORK_ROOT_MAX_COST: &str = "WORK_ROOT_MAX_COST";
pub(crate) const WORK_ROOT_MAX_SECONDS: &str = "WORK_ROOT_MAX_SECONDS";
pub(crate) const WORK_ROOT_RESERVE_TOKENS: &str = "WORK_ROOT_RESERVE_TOKENS";
pub(crate) const WORK_ROOT_RESERVE_COST: &str = "WORK_ROOT_RESERVE_COST";
pub(crate) const WORK_BUDGET_SHARE_GOAL: &str = "WORK_BUDGET_SHARE_GOAL";
pub(crate) const WORK_BUDGET_NAMES: &[&str] = &[
    WORK_ROOT_MAX_TOKENS,
    WORK_ROOT_MAX_COST,
    WORK_ROOT_MAX_SECONDS,
    WORK_ROOT_RESERVE_TOKENS,
    WORK_ROOT_RESERVE_COST,
    WORK_BUDGET_SHARE_GOAL,
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Parameter {
    pub name: String,
    pub default: Option<String>,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub legacy_environment: bool,
    pub privileges: Option<[String; 2]>,
    runtime: Option<Runtime>,
    prompt: Option<Prompt>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Text,
    Boolean,
    Choice,
    Integer,
    Float,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Rule {
    Email,
    LogfireToken,
    WebPushSubject,
    ManagerUrl,
    FernetKey,
    ProcessUrl,
    MessengerChannels,
    ProviderSecret,
    ProviderVerifyToken,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Runtime {
    kind: Kind,
    #[serde(default)]
    choices: Vec<String>,
    ge: Option<f64>,
    gt: Option<f64>,
    le: Option<f64>,
    lt: Option<f64>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    rule: Option<Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prompt {
    default: Option<String>,
    display_default: bool,
    empty_uses_default: bool,
}

#[derive(Serialize)]
struct DefaultFingerprint<'a> {
    // Python sorts the keys lexically and uses JSON without a space separator.
    default: &'a str,
    name: &'a str,
}

pub(super) fn catalogue() -> &'static [Parameter] {
    static PARAMETERS: OnceLock<Vec<Parameter>> = OnceLock::new();
    PARAMETERS.get_or_init(|| {
        serde_json::from_str(include_str!("catalogue.json"))
            .expect("the embedded parameter catalogue must match the native schema")
    })
}

pub(super) fn find_parameter(name: &str) -> Option<&'static Parameter> {
    let parameters = catalogue();
    parameters
        .binary_search_by(|parameter| parameter.name.as_str().cmp(name))
        .ok()
        .map(|index| &parameters[index])
}

impl Parameter {
    pub fn privileges(&self) -> Option<[&str; 2]> {
        self.privileges
            .as_ref()
            .map(|[read, edit]| [read.as_str(), edit.as_str()])
    }

    pub fn prompt_default(&self) -> Option<&str> {
        let prompt = self.prompt.as_ref()?;
        Some(match self.name.as_str() {
            "ai.work-objective-system-prompt" => {
                include_str!("../../app/conversation/work_command/work-objective-default.md")
                    .trim_end_matches('\n')
            }
            "ai.planner-system-prompt" => {
                include_str!("../../app/work/native_plan/planner-default.md").trim_end_matches('\n')
            }
            _ => prompt
                .default
                .as_deref()
                .or(self.default.as_deref())
                .unwrap_or_default(),
        })
    }

    pub fn prompt_digest(&self) -> Option<String> {
        let canonical = serde_json::to_string(&DefaultFingerprint {
            default: self.prompt_default()?,
            name: &self.name,
        })
        .expect("strings always serialize as JSON");
        Some(hex::encode(Sha256::digest(canonical.as_bytes())))
    }

    pub fn display_value(&self, value: Option<String>) -> Option<String> {
        if self.secret {
            None
        } else {
            value.or_else(|| {
                self.prompt
                    .as_ref()
                    .filter(|prompt| prompt.display_default)?;
                self.prompt_default().map(str::to_owned)
            })
        }
    }

    pub fn normalize(
        &self,
        value: Option<String>,
        is_dev: bool,
    ) -> Result<Option<String>, &'static str> {
        if let Some(prompt) = &self.prompt {
            return Ok(value.filter(|text| {
                !(prompt.empty_uses_default && text.trim().is_empty())
                    && Some(text.as_str()) != self.prompt_default()
            }));
        }
        let Some(runtime) = &self.runtime else {
            return Ok(value);
        };
        value
            .or_else(|| self.default.clone())
            .map(|value| runtime.normalize(value, is_dev))
            .transpose()
    }
}

impl Runtime {
    fn bounds(&self, value: f64) -> bool {
        value.is_finite()
            && self.ge.is_none_or(|minimum| value >= minimum)
            && self.gt.is_none_or(|minimum| value > minimum)
            && self.le.is_none_or(|maximum| value <= maximum)
            && self.lt.is_none_or(|maximum| value < maximum)
    }

    fn normalize(&self, value: String, is_dev: bool) -> Result<String, &'static str> {
        let value = match self.kind {
            Kind::Text => value,
            Kind::Choice if self.choices.contains(&value) => value,
            Kind::Choice => return Err("Unsupported parameter choice"),
            Kind::Boolean => match value.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" | "t" | "y" => "true".to_owned(),
                "false" | "0" | "no" | "off" | "f" | "n" => "false".to_owned(),
                _ => return Err("Expected a boolean parameter value"),
            },
            Kind::Integer => parse_integer(&value)
                .filter(|number| self.bounds(*number as f64))
                .map(|number| number.to_string())
                .ok_or("Expected a whole number within parameter bounds")?,
            Kind::Float => value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|number| self.bounds(*number))
                .map(|number| format!("{number:?}"))
                .ok_or("Expected a finite number within parameter bounds")?,
        };
        let length = value.chars().count();
        if self.min_length.is_some_and(|minimum| length < minimum)
            || self.max_length.is_some_and(|maximum| length > maximum)
        {
            return Err("Parameter length is out of bounds");
        }
        match &self.rule {
            Some(rule) => rule.normalize(value, is_dev),
            None => Ok(value),
        }
    }
}

fn parse_integer(value: &str) -> Option<i64> {
    let clean = value.trim();
    clean.parse::<i64>().ok().or_else(|| {
        // Unlike a floating-point cast, this preserves large whole numbers.
        let (whole, fractional) = clean.split_once('.')?;
        if fractional.is_empty() || !fractional.bytes().all(|digit| digit == b'0') {
            return None;
        }
        whole.parse().ok()
    })
}

fn space_or_control(value: &str) -> bool {
    value
        .chars()
        .any(|character| character.is_whitespace() || character < '\u{20}')
}

fn no_url_credentials(value: &Url) -> bool {
    value.username().is_empty() && value.password().is_none()
}

impl Rule {
    fn normalize(&self, value: String, is_dev: bool) -> Result<String, &'static str> {
        match self {
            Self::Email if value.trim().is_empty() => Ok(String::new()),
            Self::Email => {
                crate::core::user::normalized_email(&value).ok_or("Expected a valid email address")
            }
            Self::LogfireToken => {
                let cleaned = value.trim();
                if space_or_control(cleaned) {
                    return Err(
                        "The Logfire token must not contain whitespace or control characters",
                    );
                }
                Ok(cleaned.to_owned())
            }
            Self::WebPushSubject => {
                let cleaned = value.trim();
                let valid = !space_or_control(cleaned)
                    && Url::parse(cleaned).is_ok_and(|parsed| match parsed.scheme() {
                        "mailto" => {
                            parsed
                                .path()
                                .split_once('@')
                                .is_some_and(|(local, domain)| {
                                    !local.is_empty() && !domain.is_empty() && !domain.contains('@')
                                })
                                && parsed.query().is_none()
                                && parsed.fragment().is_none()
                        }
                        "https" => parsed.host().is_some() && no_url_credentials(&parsed),
                        _ => false,
                    });
                if !valid {
                    return Err("Use a mailto: contact address or an HTTPS contact URL");
                }
                Ok(cleaned.to_owned())
            }
            Self::ManagerUrl => {
                let cleaned = value.trim().trim_end_matches('/');
                if cleaned.is_empty() {
                    return Ok(String::new());
                }
                // Uri rejects malformed authorities that Url would silently repair.
                let valid = !space_or_control(cleaned)
                    && cleaned.parse::<Uri>().is_ok()
                    && Url::parse(cleaned).is_ok_and(|parsed| {
                        matches!(parsed.scheme(), "http" | "https")
                            && parsed.host().is_some()
                            && no_url_credentials(&parsed)
                            && parsed.query().is_none()
                            && parsed.fragment().is_none()
                    });
                if !valid {
                    return Err("Use an HTTP(S) URL without credentials, query or fragment");
                }
                Ok(cleaned.to_owned())
            }
            Self::FernetKey => {
                let cleaned = value.trim();
                if cleaned.is_empty() {
                    return Ok(String::new());
                }
                let unpadded = cleaned.trim_end_matches('=');
                let padded = format!("{unpadded}{}", "=".repeat((4 - unpadded.len() % 4) % 4));
                if Fernet::new(&padded).is_none() {
                    return Err("Use a valid Fernet key");
                }
                Ok(padded)
            }
            Self::ProcessUrl => {
                let normalized = value.trim().trim_end_matches('/');
                if !normalized.is_empty()
                    && !normalized.starts_with("http://")
                    && !normalized.starts_with("https://")
                {
                    return Err("Use an HTTP(S) URL");
                }
                Ok(normalized.to_owned())
            }
            Self::MessengerChannels => {
                let channels: Vec<String> = serde_json::from_str(&value)
                    .map_err(|_| "MESSENGER_ENABLED_CHANNELS must be a JSON string array")?;
                let mut unique = std::collections::BTreeSet::new();
                for channel in &channels {
                    if !matches!(
                        channel.as_str(),
                        "internal"
                            | "nextcloud_talk"
                            | "telegram"
                            | "matrix"
                            | "whatsapp"
                            | "one_bot"
                    ) || !unique.insert(channel)
                    {
                        return Err("Channels must be supported and unique");
                    }
                }
                serde_json::to_string(&channels).map_err(|_| "Cannot encode messenger channels")
            }
            Self::ProviderSecret | Self::ProviderVerifyToken => {
                let minimum = if matches!(self, Self::ProviderVerifyToken) {
                    16
                } else {
                    32
                };
                if !is_dev && !value.is_empty() && value.chars().count() < minimum {
                    return Err("Provider secret is too short");
                }
                Ok(value)
            }
        }
    }
}
