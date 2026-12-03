//! Explicit public Chat Completions bindings for worker-qualified providers.
//! The caller performs authority, database lookup, admission and HTTP I/O.

use reqwest::Url;
use serde_json::Value;

use crate::{standalone_chat, standalone_signed_chat::Input};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    UnsupportedProvider,
    UnsupportedEffort,
    UnsupportedRequest,
    InvalidEndpoint,
}

/// A proven direct DeepSeek text endpoint. It never uses the instance's
/// default profile, another provider or a URI supplied by the request.
pub struct DeepSeek {
    model: String,
    endpoint: Url,
}

impl DeepSeek {
    pub fn bind(
        catalog_code: &str,
        provider_type: &str,
        name: &str,
        base: &str,
    ) -> Result<Self, Fault> {
        if catalog_code != standalone_chat::CATALOG
            || provider_type != "openai_compatible"
            || !standalone_chat::qualified(name, Some("none"))
        {
            return Err(Fault::UnsupportedProvider);
        }
        let url = Url::parse(base).map_err(|_| Fault::InvalidEndpoint)?;
        let official = url.scheme() == "https"
            && url.host_str() == Some(standalone_chat::HOST)
            && url.port().is_none();
        let loopback =
            url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
        if !(official || loopback)
            || url.path().trim_end_matches('/') != "/v1"
            || url.as_str().trim_end_matches('/') != base.trim_end_matches('/')
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Fault::InvalidEndpoint);
        }
        let endpoint = Url::parse(&format!(
            "{}{}",
            url.as_str().trim_end_matches('/'),
            standalone_chat::PATH
        ))
        .map_err(|_| Fault::InvalidEndpoint)?;
        Ok(Self {
            model: name.to_owned(),
            endpoint,
        })
    }

    pub fn endpoint(&self) -> &Url {
        &self.endpoint
    }

    /// This first profile is the already qualified single-choice, explicitly
    /// non-reasoning stream. Do not silently reinterpret DeepSeek's default
    /// thinking or convert another effort into this profile.
    pub fn parse_input(body: Value) -> Result<Input, Fault> {
        Input::parse(Self::caller_body(body)?).map_err(|_| Fault::UnsupportedRequest)
    }

    fn caller_body(mut body: Value) -> Result<Value, Fault> {
        let fields = body.as_object_mut().ok_or(Fault::UnsupportedRequest)?;
        if !matches!(
            fields
                .remove("reasoning_effort")
                .as_ref()
                .and_then(Value::as_str),
            Some("none")
        ) {
            return Err(Fault::UnsupportedEffort);
        }
        if fields.get("stream").and_then(Value::as_bool) != Some(true)
            || fields
                .get("n")
                .is_some_and(|value| value.as_u64() != Some(1))
            || fields
                .get("stream_options")
                .is_some_and(|value| value != &serde_json::json!({"include_usage":true}))
        {
            return Err(Fault::UnsupportedRequest);
        }
        Ok(body)
    }

    pub(super) fn project(&self, mut body: Value) -> Value {
        let native = standalone_chat::body(self.model.clone(), String::new(), String::new(), None);
        body["model"] = native["model"].clone();
        body["thinking"] = native["thinking"].clone();
        body["stream_options"] = native["stream_options"].clone();
        body
    }

    /// The ordinary wire can publish partial text, but only the worker's
    /// complete terminal evidence can admit a successful DeepSeek receipt.
    pub(super) fn receipt(bounded_stream: &[u8]) -> Result<(String, Value), &'static str> {
        standalone_chat::receipt(bounded_stream, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn profile() -> DeepSeek {
        DeepSeek::bind(
            "deepseek",
            "openai_compatible",
            "deepseek-v4-pro",
            "http://127.0.0.1:23452/v1",
        )
        .unwrap()
    }

    #[test]
    fn requires_exact_provider_model_origin_and_explicit_non_reasoning() {
        for (code, name, url) in [
            (
                "openrouter",
                "deepseek-v4-pro",
                "https://api.deepseek.com/v1",
            ),
            (
                "deepseek",
                "deepseek-v4-flash",
                "https://api.deepseek.com/v1",
            ),
            (
                "deepseek",
                "deepseek-v4-pro",
                "https://api.deepseek.com.untrusted.invalid/v1",
            ),
            ("deepseek", "deepseek-v4-pro", "https://api.deepseek.com/v2"),
            (
                "deepseek",
                "deepseek-v4-pro",
                "https://api.deepseek.com:444/v1",
            ),
            (
                "deepseek",
                "deepseek-v4-pro",
                "http://127.0.0.1:23452/v1?token=untrusted",
            ),
            ("deepseek", "deepseek-v4-pro", "http://127.1:23452/v1"),
        ] {
            assert!(DeepSeek::bind(code, "openai_compatible", name, url).is_err());
        }
        let mut input = json!({"model":"explicit-user-model", "messages":[{"role":"user","content":"Synthetic"}], "stream":true});
        assert!(matches!(
            DeepSeek::parse_input(input.clone()),
            Err(Fault::UnsupportedEffort)
        ));
        input["reasoning_effort"] = json!("high");
        assert!(matches!(
            DeepSeek::parse_input(input.clone()),
            Err(Fault::UnsupportedEffort)
        ));
        input["reasoning_effort"] = json!("none");
        assert!(DeepSeek::parse_input(input.clone()).is_ok());
        let expected = profile().project(DeepSeek::caller_body(input.clone()).unwrap());
        assert_eq!(
            profile().endpoint().as_str(),
            "http://127.0.0.1:23452/v1/chat/completions"
        );
        assert_eq!(expected["model"], "deepseek-v4-pro");
        assert_eq!(expected["messages"], input["messages"]);
        assert_eq!(expected["thinking"], json!({"type":"disabled"}));
        assert_eq!(expected["stream_options"], json!({"include_usage":true}));
        assert!(expected.get("reasoning_effort").is_none());
        input["n"] = json!(2);
        assert!(matches!(
            DeepSeek::parse_input(input),
            Err(Fault::UnsupportedRequest)
        ));
    }

    #[test]
    fn qualifies_the_vendor_stop_and_cache_receipt_not_an_unmetered_eof() {
        let text = json!({"id":"synthetic-direct", "choices":[{"index":0,"delta":{"content":"Direct response"},"finish_reason":null}]});
        let usage = json!({"prompt_tokens":12,"completion_tokens":3,"total_tokens":15,
            "prompt_cache_hit_tokens":8,"prompt_cache_miss_tokens":4});
        let stop = json!({"id":"synthetic-direct","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":usage});
        let incomplete = format!("data: {text}\n\ndata: {stop}\n\n");
        assert!(DeepSeek::receipt(incomplete.as_bytes()).is_err());
        let complete = incomplete + "data: [DONE]\n\n";
        let (answer, receipt) = DeepSeek::receipt(complete.as_bytes()).unwrap();
        assert_eq!(answer, "Direct response");
        assert_eq!(receipt["usage"]["input_tokens_details"]["cached_tokens"], 8);
        assert_eq!(receipt["usage"]["input_tokens"], 12);
    }
}
