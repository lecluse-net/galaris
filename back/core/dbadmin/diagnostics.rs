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
#[path = "tests/diagnostics/mod.rs"]
mod tests;
