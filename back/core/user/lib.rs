//! Native authentication rules and maintenance for persistent browser sessions.

pub mod access;
pub mod account_removal;
pub mod admin_account;
pub mod admin_creation;
pub mod admin_directory;
pub mod avatar_mutation;
pub mod help;
pub mod invitation;
pub mod invitation_issuance;
pub mod login;
pub mod mfa;
pub mod mfa_enrollment;
pub mod personal_tokens;
pub mod profile;
pub mod refresh;
pub mod refresh_storage;
pub mod registration;
pub mod retention;

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct FailedLogin {
    previous_attempts: i64,
    threshold: i64,
    base_seconds: u64,
    max_seconds: u64,
}

impl FailedLogin {
    fn record(&self) -> Result<(i64, Option<u64>), &'static str> {
        let attempts = self
            .previous_attempts
            .checked_add(1)
            .ok_or("login attempt overflow")?;
        if attempts < self.threshold {
            return Ok((attempts, None));
        }
        let exponent = attempts.saturating_sub(self.threshold).min(20);
        let seconds = self
            .base_seconds
            .saturating_mul(1 << exponent)
            .min(self.max_seconds);
        Ok((attempts, Some(seconds)))
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let login: FailedLogin =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid failed login")?;
    send(output, json!(login.record()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_login_delays_progress_to_the_configured_cap() {
        for (previous_attempts, expected_delay) in [
            (3, None),
            (4, Some(30)),
            (5, Some(60)),
            (10, Some(1920)),
            (12, Some(3600)),
            (i64::MAX - 1, Some(3600)),
        ] {
            let login = FailedLogin {
                previous_attempts,
                threshold: 5,
                base_seconds: 30,
                max_seconds: 3600,
            };
            assert_eq!(login.record(), Ok((previous_attempts + 1, expected_delay)));
        }
    }
}
