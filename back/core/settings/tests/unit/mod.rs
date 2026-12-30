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
