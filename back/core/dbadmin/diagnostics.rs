const LIMIT: usize = 4_000;
const HEAD: usize = LIMIT / 2;
const SEPARATOR: &str = "\n... diagnostic truncated ...\n";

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

}
