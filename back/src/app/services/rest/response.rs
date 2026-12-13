use super::*;
use regex::Regex;
use serde_json::json;
use std::fmt::Write;

pub(super) fn redactor(secrets: BTreeSet<String>) -> Option<Option<Regex>> {
    let mut variants = BTreeSet::new();
    for secret in secrets.into_iter().filter(|s| !s.is_empty()) {
        // Python quote(...,safe=""), quote_plus and form-encoded query values.
        let mut quoted = String::new();
        for b in secret.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                quoted.push(char::from(b))
            } else {
                write!(quoted, "%{b:02X}").ok()?;
            }
        }
        variants.insert(quoted.replace("%20", "+"));
        variants.insert(quoted);
        variants.insert(url::form_urlencoded::byte_serialize(secret.as_bytes()).collect());
        variants.insert(secret);
    }
    if variants.is_empty() {
        return Some(None);
    }
    let mut patterns: Vec<_> = variants.into_iter().collect();
    patterns.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let regex = Regex::new(
        &patterns
            .iter()
            .map(|s| regex::escape(s))
            .collect::<Vec<_>>()
            .join("|"),
    )
    .ok()?;
    Some(Some(regex))
}

fn clean(value: Value, mask: &Regex) -> Value {
    match value {
        Value::String(s) => Value::String(mask.replace_all(&s, "[redacted]").into_owned()),
        Value::Array(values) => Value::Array(values.into_iter().map(|v| clean(v, mask)).collect()),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(k, v)| {
                    (
                        mask.replace_all(&k, "[redacted]").into_owned(),
                        clean(v, mask),
                    )
                })
                .collect(),
        ),
        v => v,
    }
}

impl Prepared {
    pub(crate) async fn send(self) -> Result<Value, Error> {
        // Never propagate transport errors: their display and debug forms may
        // include an authenticated query string. HTTP status is a result.
        let mut response = self
            .client
            .execute(self.request)
            .await
            .map_err(|_| Error::Unknown)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unknown)? {
            if chunk.len() > self.limit - bytes.len() {
                return Err(Error::Unknown);
            }
            bytes.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&bytes);
        let body = serde_json::from_str::<Value>(&text)
            .unwrap_or_else(|_| Value::String(text.into_owned()));
        let mut headers = BTreeMap::<String, String>::new();
        for (name, value) in response.headers() {
            if matches!(
                name.as_str(),
                "set-cookie" | "authorization" | "proxy-authorization"
            ) {
                continue;
            }
            let entry = headers.entry(name.as_str().to_owned()).or_default();
            if !entry.is_empty() {
                entry.push_str(", ");
            }
            entry.push_str(&String::from_utf8_lossy(value.as_bytes()));
        }
        let headers = json!(headers);
        let (body, headers) = match self.secrets {
            Some(mask) => (clean(body, &mask), clean(headers, &mask)),
            None => (body, headers),
        };
        Ok(json!({"status_code":response.status().as_u16(),"headers":headers,"body":body}))
    }
}
