//! Reject credential-like material before storing durable editorial text.

use std::sync::LazyLock;

use regex::Regex;

static PRIVATE_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----").unwrap());

static BEARER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{12,}").unwrap());

static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(api[_ -]?key|password|passwd|token|secret)\b(\s*[:=]\s*)(<redacted>|[^\s,;<>"']+)"#).unwrap()
});

pub(crate) fn safe_text(text: &str) -> bool {
    !PRIVATE_KEY.is_match(text)
        && !BEARER.is_match(text)
        && ASSIGNMENT.captures_iter(text).all(|matched| {
            let label = matched.get(1).expect("fixed group");
            let (_, [_, separator, value]) = matched.extract();
            if label.as_str().eq_ignore_ascii_case("secret") && separator.contains(':') {
                let preceding = text[..label.start()]
                    .chars()
                    .rev()
                    .find(|c| matches!(c, '\r' | '\n') || !c.is_whitespace());
                if preceding.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    return true;
                }
            }
            matches!(
                value.to_ascii_lowercase().as_str(),
                "[redacted]" | "<redacted>" | "***" | "xxxxx" | "example"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::safe_text;

    #[test]
    fn prose_and_placeholders_do_not_mask_real_credentials() {
        for value in [
            "I can keep a secret: surprise",
            "api-key=Example",
            "secret: [redacted]",
        ] {
            assert!(safe_text(value), "unexpected refusal for {value}");
        }
        for value in [
            "Password: SyntheticOnly",
            "hello\nsecret: SyntheticOnly",
            "Bearer abcdef0123456",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
        ] {
            assert!(!safe_text(value));
        }
    }
}
