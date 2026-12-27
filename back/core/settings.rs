use std::{env, error::Error, fmt, path::PathBuf, time::Duration};

use tracing::Level;

// Isolate synthetic slow-peer tests without changing process-wide settings.
#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_CONTROL_TIMEOUT: Option<Duration>;
}

/// Short remote exchanges only. A setting of zero leaves the exchange to
/// the caller's cancellation policy. Each protocol keeps its own default.
pub(crate) fn remote_control_timeout(default: u32) -> Option<Duration> {
    #[cfg(test)]
    if let Ok(duration) = TEST_CONTROL_TIMEOUT.try_with(|duration| *duration) {
        return duration;
    }
    let value = env::var("REMOTE_CONTROL_TIMEOUT_SECONDS").ok();
    control_duration(value.as_deref(), default)
}

fn control_duration(value: Option<&str>, default: u32) -> Option<Duration> {
    let seconds = value.and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(default);
    (seconds != 0).then(|| Duration::from_secs(seconds.into()))
}

pub(crate) async fn remote_control<T>(
    default: u32,
    operation: impl Future<Output = T>,
) -> Result<T, tokio::time::error::Elapsed> {
    match remote_control_timeout(default) {
        Some(duration) => tokio::time::timeout(duration, operation).await,
        None => Ok(operation.await),
    }
}

#[test]
fn remote_control_preserves_defaults_and_explicit_overrides() {
    assert_eq!(control_duration(Some(""), 8), Some(Duration::from_secs(8)));
    assert_eq!(control_duration(None, 30), Some(Duration::from_secs(30)));
    assert_eq!(control_duration(Some(" 90 "), 8), Some(Duration::from_secs(90)));
    assert_eq!(control_duration(Some("0"), 8), None);
}

// Probes must work before the parameter store is available. The HTTP probe
// has a shorter default because Compose stops waiting after four seconds.
pub(crate) fn db_probe_seconds(value: Option<&str>, default: u32) -> u32 {
    value.and_then(|s| s.parse::<i32>().ok())
        .and_then(|seconds| u32::try_from(seconds).ok())
        .unwrap_or(default)
}

pub(crate) async fn db_probe<T>(
    seconds: u32,
    operation: impl Future<Output = T>,
) -> Result<T, tokio::time::error::Elapsed> {
    if seconds == 0 {
        return Ok(operation.await);
    }
    tokio::time::timeout(Duration::from_secs(seconds.into()), operation).await
}

pub struct Settings {
    pub app_name: String,
    pub app_env: String,
    pub app_host: String,
    pub log_level: Level,
    pub encryption_master_key: Option<String>,
    pub dbadmin_timeout: Duration,
    pub memory_cleanup_root: Option<PathBuf>,
    pub database: DatabaseSettings,
}

pub struct DatabaseSettings {
    pub host: String,
    pub port: u16,
    pub name: String,
    pub user: String,
    pub password: String,
    pub max_connections: u32,
    pub acquire_timeout: Duration,
    pub recycle: Option<Duration>,
    pub pre_ping: bool,
    pub statement_timeout_ms: u32,
    pub lock_timeout_ms: u32,
}

#[derive(Debug)]
pub struct InvalidSetting(&'static str, &'static str);

impl fmt::Display for InvalidSetting {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} {}", self.0, self.1)
    }
}

impl Error for InvalidSetting {}

impl Settings {
    pub fn from_env() -> Result<Self, InvalidSetting> {
        Self::read(|name| match env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => Err(InvalidSetting(name, "must be UTF-8")),
        })
    }

    fn read(
        lookup: impl Fn(&'static str) -> Result<Option<String>, InvalidSetting>,
    ) -> Result<Self, InvalidSetting> {
        let value = |name, default: &str| Ok(lookup(name)?.unwrap_or_else(|| default.to_owned()));
        let nonempty = |name, default| {
            let raw: String = value(name, default)?;
            if raw.is_empty() {
                return Err(InvalidSetting(name, "must not be empty"));
            }
            Ok(raw)
        };
        let number = |name, default, minimum| parse_number(name, value(name, default)?, minimum);

        let port = number("POSTGRES_PORT", "5432", 1)?;
        let pool_size = number("DB_POOL_SIZE", "20", 1)?;
        let overflow = number("DB_MAX_OVERFLOW", "20", 0)?;
        let max_connections = pool_size.checked_add(overflow).ok_or(InvalidSetting(
            "DB_MAX_OVERFLOW",
            "exceeds the connection limit when added to DB_POOL_SIZE",
        ))?;
        let acquire_timeout = value("DB_POOL_TIMEOUT", "30")?
            .parse::<f64>()
            .ok()
            .filter(|seconds| *seconds >= 1.0)
            .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
            .ok_or(InvalidSetting(
                "DB_POOL_TIMEOUT",
                "must be a finite duration of at least one second",
            ))?;
        let recycle = match value("DB_POOL_RECYCLE", "1800")?.as_str() {
            "-1" => None,
            seconds => Some(Duration::from_secs(u64::from(parse_number(
                "DB_POOL_RECYCLE",
                seconds.to_owned(),
                0,
            )?))),
        };
        let pre_ping = match value("DB_POOL_PRE_PING", "true")?
            .to_ascii_lowercase()
            .as_str()
        {
            "1" | "true" | "on" | "yes" | "t" | "y" => true,
            "0" | "false" | "off" | "no" | "f" | "n" => false,
            _ => return Err(InvalidSetting("DB_POOL_PRE_PING", "must be a boolean")),
        };
        let log_level = match value("LOG_LEVEL", "INFO")?.as_str() {
            "TRACE" => Level::TRACE,
            "DEBUG" => Level::DEBUG,
            "INFO" | "SUCCESS" => Level::INFO,
            "WARNING" => Level::WARN,
            "ERROR" | "CRITICAL" => Level::ERROR,
            _ => {
                return Err(InvalidSetting(
                    "LOG_LEVEL",
                    "must be TRACE, DEBUG, INFO, SUCCESS, WARNING, ERROR or CRITICAL",
                ));
            }
        };
        let dbadmin_timeout = value("DBADMIN_COMMAND_TIMEOUT_SECONDS", "0")?
            .parse::<f64>()
            .ok()
            .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
            .filter(|duration| duration.as_millis() <= i32::MAX as u128)
            .ok_or(InvalidSetting(
                "DBADMIN_COMMAND_TIMEOUT_SECONDS",
                "must be a nonnegative PostgreSQL timeout in seconds",
            ))?;

        Ok(Self {
            app_name: value("APP_NAME", "galaris")?,
            app_env: value("APP_ENV", "prod")?,
            app_host: value("APP_HOST", "http://localhost:8484")?,
            log_level,
            encryption_master_key: lookup("ENCRYPTION_MASTER_KEY")?,
            dbadmin_timeout,
            memory_cleanup_root: lookup("GALARIS_MEMORY_ROOT")?.map(PathBuf::from),
            database: DatabaseSettings {
                host: nonempty("POSTGRES_HOST", "postgres")?,
                port: u16::try_from(port)
                    .map_err(|_| InvalidSetting("POSTGRES_PORT", "must be between 1 and 65535"))?,
                name: nonempty("POSTGRES_DB", "galaris")?,
                user: nonempty("POSTGRES_USER", "galaris")?,
                password: nonempty("POSTGRES_PASSWORD", "app_secret")?,
                max_connections,
                acquire_timeout,
                recycle,
                pre_ping,
                statement_timeout_ms: number("DB_STATEMENT_TIMEOUT_MS", "120000", 1000)?,
                lock_timeout_ms: number("DB_LOCK_TIMEOUT_MS", "10000", 100)?,
            },
        })
    }

    pub fn is_dev(&self) -> bool {
        self.app_env == "dev"
    }
}

fn parse_number(name: &'static str, raw: String, minimum: u32) -> Result<u32, InvalidSetting> {
    raw.parse::<u32>()
        .ok()
        .filter(|number| *number >= minimum)
        .ok_or(InvalidSetting(name, "is outside its allowed numeric range"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(values: &[(&str, &str)]) -> Result<Settings, InvalidSetting> {
        Settings::read(|name| {
            Ok(values
                .iter()
                .find_map(|(key, value)| (*key == name).then(|| (*value).to_owned())))
        })
    }

    #[test]
    fn only_dev_enables_development_and_other_labels_are_preserved() {
        assert_eq!(settings(&[]).unwrap().app_env, "prod");
        for label in ["dev", "prod", "demo", "test", "Dev", ""] {
            let config = settings(&[("APP_ENV", label)]).unwrap();
            assert_eq!(config.app_env, label);
            assert_eq!(config.is_dev(), label == "dev");
        }
    }

    #[test]
    fn database_settings_match_the_deployment_contract() {
        let defaults = settings(&[]).unwrap().database;
        assert_eq!(defaults.port, 5432);
        assert_eq!(defaults.max_connections, 40);
        let custom = settings(&[
            ("POSTGRES_HOST", "db.example"),
            ("POSTGRES_PORT", "5544"),
            ("POSTGRES_PASSWORD", "a@b:x/y"),
            ("DB_POOL_SIZE", "2"),
            ("DB_MAX_OVERFLOW", "3"),
            ("DB_POOL_TIMEOUT", "1.5"),
            ("DB_POOL_RECYCLE", "-1"),
            ("DB_POOL_PRE_PING", "false"),
        ])
        .unwrap()
        .database;
        assert_eq!(custom.host, "db.example");
        assert_eq!(custom.port, 5544);
        assert_eq!(custom.password, "a@b:x/y");
        assert_eq!(custom.max_connections, 5);
        assert_eq!(custom.acquire_timeout, Duration::from_millis(1500));
        assert_eq!(custom.recycle, None);
        assert!(!custom.pre_ping);
    }

    #[test]
    fn invalid_configuration_reports_keys_without_echoing_values() {
        for (key, value) in [
            ("POSTGRES_PORT", "67890"),
            ("POSTGRES_PASSWORD", ""),
            ("DB_POOL_SIZE", "0"),
            ("DB_POOL_TIMEOUT", "inf"),
            ("DB_LOCK_TIMEOUT_MS", "99"),
            ("LOG_LEVEL", "synthetic-private-value"),
        ] {
            let Err(error) = settings(&[(key, value)]) else {
                panic!("expected invalid {key}")
            };
            let message = error.to_string();
            assert!(message.starts_with(key));
            assert!(value.is_empty() || !message.contains(value));
        }
    }
}
