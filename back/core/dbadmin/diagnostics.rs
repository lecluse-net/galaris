use std::{env, sync::LazyLock};

use regex::Regex;

const LIMIT: usize = 4_000;
const HEAD: usize = LIMIT / 2;
const SEPARATOR: &str = "\n... diagnostic truncated ...\n";

// Old receipts can come from older runtimes with a different redaction policy.
static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)-----BEGIN [^-]*PRIVATE KEY-----.*?(?:-----END [^-]*PRIVATE KEY-----|$)")
        .unwrap()
});
static URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[a-zA-Z][a-zA-Z0-9+.-]*://[^\s<>"']+"#).unwrap());
static BEARER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bBearer\s+[^\s,;"']+"#).unwrap());
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)(["']?(?:api[_-]?key|authorization|cookie|password|passwd|credential|"#,
        r#"(?:access[_-]?|refresh[_-]?)?token|secret|private[_-]?key)["']?\s*[:=]\s*)"#,
        r#"(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^\s,;]+)"#,
    ))
    .unwrap()
});
static OPAQUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_+/=-]{32,}").unwrap());

/// Keep the credential borrowed from settings, out of the returned summary.
#[derive(Clone, Copy)]
pub(super) struct DiagnosticPolicy<'a> {
    postgres_password: &'a str,
}

impl<'a> DiagnosticPolicy<'a> {
    pub(super) fn new(postgres_password: &'a str) -> Self {
        Self { postgres_password }
    }

    pub(super) fn sanitize(self, message: &str) -> String {
        let mut message = message.replace('\0', "");
        if !self.postgres_password.is_empty() {
            message = message.replace(self.postgres_password, "***");
        }
        if message.chars().count() <= LIMIT {
            return message;
        }
        let head_end = message.char_indices().nth(HEAD).unwrap().0;
        let tail = LIMIT - HEAD - SEPARATOR.chars().count();
        let tail_start = message.char_indices().rev().nth(tail - 1).unwrap().0;
        format!(
            "{}{SEPARATOR}{}",
            &message[..head_end],
            &message[tail_start..]
        )
    }

    pub(super) fn historical_receipt(self, message: &str) -> String {
        let mut message: String = message
            .chars()
            .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
            .collect();
        let mut secrets: Vec<_> = env::vars_os()
            .filter_map(|(name, value)| {
                let name = name.to_str()?.to_ascii_uppercase();
                let sensitive = [
                    "PASSWORD",
                    "SECRET",
                    "TOKEN",
                    "CREDENTIAL",
                    "PRIVATE_KEY",
                    "API_KEY",
                    "MASTER_KEY",
                ]
                .iter()
                .any(|needle| name.contains(needle));
                let value = value.into_string().ok()?;
                (sensitive && !value.is_empty()).then_some(value)
            })
            .collect();
        // A shorter secret must not partially reveal a longer one.
        secrets.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
        for secret in secrets {
            message = message.replace(&secret, "***");
        }
        let private = PRIVATE_KEY.replace_all(&message, "[redacted private key]");
        let urls = URL.replace_all(&private, "[redacted URL]");
        let bearer = BEARER.replace_all(&urls, "Bearer ***");
        let fields = ASSIGNMENT.replace_all(&bearer, "${1}***");
        let opaque = OPAQUE.replace_all(&fields, "[redacted opaque value]");
        self.sanitize(&opaque)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_cause_and_trailer_and_masks_before_truncating() {
        let secret = "synthetic-only-dbadmin-credential";
        let message = format!(
            "SQLSTATE GX001 {secret}\0 {} rollback failed {secret}",
            "ç".repeat(5_000)
        );
        let safe = DiagnosticPolicy::new(secret).sanitize(&message);
        assert_eq!(safe.chars().count(), LIMIT);
        assert!(safe.starts_with("SQLSTATE GX001 ***"));
        assert!(safe.ends_with("rollback failed ***"));
        assert!(!safe.contains(secret) && !safe.contains('\0'));
    }

    #[test]
    fn historical_receipts_mask_credentials_without_losing_the_original_cause() {
        let safe = DiagnosticPolicy::new("synthetic-current-postgres-value").historical_receipt(concat!(
            "legacy conversion SQLSTATE GX001; password='fixture-old credential'; token=fixture-old-token; ",
            "url=postgres://fixture:fixture-old-dsn@example.invalid/db; Bearer fixture-old-bearer; ",
            "opaque=0123456789abcdef0123456789abcdef; synthetic-current-postgres-value; ",
            "-----BEGIN TEST PRIVATE KEY-----\nfixture-old-pem\n-----END TEST PRIVATE KEY-----",
        ));
        assert!(safe.starts_with("legacy conversion SQLSTATE GX001; password=***; token=***;"));
        assert!(
            !safe.contains("fixture-old") && !safe.contains("synthetic-current-postgres-value")
        );
        assert!(safe.contains("[redacted private key]"));
    }
}
