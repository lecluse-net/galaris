//! Life cycle of PostgreSQL connections serving HTTP and background work.

use std::time::{Duration, Instant};

use sqlx::postgres::PgPoolOptions;

pub struct PoolLifecycle {
    acquire: Duration,
    recycle: Recycle,
    pre_ping: bool,
}

enum Recycle {
    Off,
    After(Duration),
    EveryCheckout,
}

impl PoolLifecycle {
    pub fn from_environment() -> Result<Self, String> {
        Self::parse(
            &value("DB_POOL_TIMEOUT", "30")?,
            &value("DB_POOL_RECYCLE", "1800")?,
            &value("DB_POOL_PRE_PING", "true")?,
        )
    }

    fn parse(timeout: &str, recycle: &str, pre_ping: &str) -> Result<Self, String> {
        let acquire = timeout
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| *value >= 1.0)
            .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
            .filter(|duration| Instant::now().checked_add(*duration).is_some())
            .ok_or("DB_POOL_TIMEOUT has an invalid value")?;
        let recycle = match recycle.trim().parse::<i64>() {
            Ok(-1) => Recycle::Off,
            Ok(0) => Recycle::EveryCheckout,
            Ok(seconds) if seconds > 0 => {
                let duration = Duration::from_secs(seconds as u64);
                if Instant::now().checked_add(duration).is_none() {
                    return Err("DB_POOL_RECYCLE has an invalid value".to_owned());
                }
                Recycle::After(duration)
            }
            _ => return Err("DB_POOL_RECYCLE has an invalid value".to_owned()),
        };
        let pre_ping = match pre_ping.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "yes" | "y" => true,
            "0" | "false" | "f" | "off" | "no" | "n" => false,
            _ => return Err("DB_POOL_PRE_PING has an invalid value".to_owned()),
        };
        Ok(Self {
            acquire,
            recycle,
            pre_ping,
        })
    }

    pub(super) fn options(&self, max_connections: u32) -> PgPoolOptions {
        let options = PgPoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(self.acquire)
            .test_before_acquire(self.pre_ping);
        match self.recycle {
            Recycle::Off => options.max_lifetime(None),
            Recycle::After(duration) => options.max_lifetime(duration),
            Recycle::EveryCheckout => options
                .max_lifetime(None)
                .after_release(|_, _| Box::pin(async { Ok(false) })),
        }
    }
}

fn value(name: &str, default: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(value) => Ok(value),
        Err(std::env::VarError::NotPresent) => Ok(default.to_owned()),
        Err(_) => Err(format!("{name} has an invalid value")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_lifecycle_keeps_fractional_seconds_and_explicit_disable_values() {
        let options = PoolLifecycle::parse("1.25", "-1", "Off")
            .unwrap()
            .options(4);
        assert_eq!(options.get_acquire_timeout(), Duration::from_millis(1250));
        assert_eq!(options.get_max_lifetime(), None);
        assert!(!options.get_test_before_acquire());
        let options = PoolLifecycle::parse("30", "1800", "yes")
            .unwrap()
            .options(4);
        assert_eq!(options.get_max_lifetime(), Some(Duration::from_secs(1800)));
        assert!(options.get_test_before_acquire());
        assert!(PoolLifecycle::parse("0.99", "1800", "true").is_err());
        assert!(PoolLifecycle::parse("inf", "1800", "true").is_err());
        assert!(PoolLifecycle::parse("30", "-2", "true").is_err());
        assert!(PoolLifecycle::parse("30", "1800", "fixture invalid flag").is_err());
    }
}
