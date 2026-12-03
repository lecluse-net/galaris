//! Validate signed provider declarations before registration.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Authentication {
    ApiKey,
    OptionalApiKey,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Protocol {
    ChatCompletions,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    base_url: String,
    auth_type: Authentication,
    protocol: Protocol,
}

#[derive(Deserialize)]
struct Request {
    definition: String,
}

fn validate(definition: &str) -> Result<Profile, &'static str> {
    let profile: Profile =
        serde_json::from_str(definition).map_err(|_| "invalid provider profile definition")?;
    let url = reqwest::Url::parse(&profile.base_url).map_err(|_| "invalid provider base URL")?;
    let admitted_scheme = match url.scheme() {
        "https" => url.host().is_some(),
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "[::1]")),
        _ => false,
    };
    if profile.base_url.chars().count() > 500
        || !admitted_scheme
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.as_str().trim_end_matches('/') != profile.base_url.trim_end_matches('/')
    {
        return Err("invalid provider base URL");
    }
    Ok(profile)
}

/// Qualify a signed declaration without creating a connection or opening its endpoint.
pub fn validate_definition(definition: &str) -> Result<(), &'static str> {
    validate(definition).map(drop)
}

/// A Chat declaration passed by the composition from its verified registry.
/// The constructor validates the supplied definition, not the archive signature.
pub struct SignedChatProfile {
    code: String,
    digest: String,
    display_name: String,
    profile: Profile,
}

impl SignedChatProfile {
    pub fn from_verified_source(
        code: &str,
        digest: &str,
        display_name: &str,
        definition: &str,
    ) -> Result<Self, &'static str> {
        if !code.contains('.')
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("invalid signed provider identity");
        }
        Ok(Self {
            code: code.to_owned(),
            digest: digest.to_owned(),
            display_name: display_name.to_owned(),
            profile: validate(definition)?,
        })
    }

    pub fn code(&self) -> &str {
        &self.code
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn display_name(&self) -> &str {
        &self.display_name
    }
    pub fn base_url(&self) -> &str {
        &self.profile.base_url
    }

    pub fn requires_api_key(&self) -> bool {
        matches!(self.profile.auth_type, Authentication::ApiKey)
    }

    /// Require deliberate reconfiguration before carrying a stored key to a
    /// relocated endpoint, including when a new release is properly signed.
    pub(super) fn chat_endpoint(&self, configured_base_url: &str) -> Option<reqwest::Url> {
        let base = self.base_url().trim_end_matches('/');
        if base != configured_base_url.trim_end_matches('/') {
            return None;
        }
        reqwest::Url::parse(&format!("{base}/chat/completions")).ok()
    }
}

/// Render the public fixed-profile item. The catalogue joins a masked connection separately.
pub fn catalogue_item(code: &str, label_en: &str, definition: &str) -> Result<Value, &'static str> {
    let profile = validate(definition)?;
    let api_key_required = matches!(profile.auth_type, Authentication::ApiKey);
    Ok(json!({
        "key": format!("catalog:{code}"),
        "code": code,
        "display_name": label_en,
        "provider_type": "openai_compatible",
        "auth_type": profile.auth_type,
        "default_base_url": profile.base_url,
        "token_url": null,
        "documentation_url": "",
        "icon": "smart_toy",
        "color": "solaire-blue",
        "api_key_required": api_key_required,
        "supports_transcription": false,
        "capabilities": ["chat"],
        "configuration_fields": [],
        "supports_model_management": false,
        "supports_quota": false,
        "supports_management_key": false,
        "management_key_url": null,
        "is_custom": false,
        "connection": null,
        "default_max_concurrent_calls": 10,
    }))
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let mut frame = String::new();
    input
        .read_line(&mut frame)
        .map_err(|_| "could not read provider profile")?;
    let request: Request =
        serde_json::from_str(&frame).map_err(|_| "invalid provider profile request")?;
    let profile = validate(&request.definition)?;
    serde_json::to_writer(&mut *output, &profile)
        .map_err(|_| "could not write provider profile")?;
    writeln!(output).map_err(|_| "could not write provider profile")
}

#[cfg(test)]
mod tests {
    use super::{SignedChatProfile, validate};

    #[test]
    fn signed_chat_endpoint_never_retargets_a_configured_credential() {
        let profile = SignedChatProfile::from_verified_source(
            "example.chat", &"a".repeat(64), "Synthetic provider",
            r#"{"base_url":"http://127.0.0.1:8000/signed/v1/","auth_type":"api_key","protocol":"chat_completions"}"#,
        ).unwrap();
        assert_eq!(
            profile
                .chat_endpoint("http://127.0.0.1:8000/signed/v1")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:8000/signed/v1/chat/completions"
        );
        for different in [
            "http://127.0.0.1:8000/other/v1",
            "http://127.0.0.1:8001/signed/v1",
            "https://example.invalid/signed/v1",
        ] {
            assert!(profile.chat_endpoint(different).is_none());
        }
    }

    #[test]
    fn admits_https_and_exact_loopback_http_without_url_extras() {
        for (endpoint, accepted) in [
            ("https://provider.example/v1", true),
            ("https://provider.example", true),
            ("http://127.0.0.1:8000/v1", true),
            ("http://[::1]:8000/v1", true),
            ("http://provider.example/v1", false),
            ("http://127.1:8000/v1", false),
            ("https://secret@provider.example/v1", false),
            ("https://provider.example/v1?key=value", false),
            ("https://provider.example/v1#token", false),
        ] {
            let definition = serde_json::json!({
                "base_url": endpoint,
                "auth_type": "api_key",
                "protocol": "chat_completions",
            });
            assert_eq!(
                validate(&definition.to_string()).is_ok(),
                accepted,
                "{endpoint}"
            );
        }
    }
}
