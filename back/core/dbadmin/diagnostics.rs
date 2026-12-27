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
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_entire_diagnostic_and_masks_credentials() {
        let secret = "synthetic-only-dbadmin-credential";
        let message = format!(
            "SQLSTATE GX001 {secret}\0 {} rollback failed {secret}",
            "ç".repeat(5_000)
        );
        let safe = DiagnosticPolicy::new(secret).sanitize(&message);
        assert_eq!(
            safe,
            format!("SQLSTATE GX001 *** {} rollback failed ***", "ç".repeat(5_000))
        );
        assert!(safe.starts_with("SQLSTATE GX001 ***"));
        assert!(safe.ends_with("rollback failed ***"));
        assert!(!safe.contains(secret) && !safe.contains('\0'));
    }
}
