use std::{collections::BTreeMap, env};

pub(super) use crate::core::dbadmin::backup::Postgres;

pub(super) fn configured(installed: &BTreeMap<String, String>) -> std::io::Result<Postgres> {
    let setting = |name: &str, default: &str| {
        installed
            .get(name)
            .cloned()
            .or_else(|| env::var(name).ok())
            .unwrap_or_else(|| default.into())
    };
    let database = setting("POSTGRES_DB", "galaris");
    let mut variables = BTreeMap::new();
    for (suffix, default) in [
        ("HOST", "postgres"),
        ("PORT", "5432"),
        ("USER", "galaris"),
        ("PASSWORD", ""),
    ] {
        variables.insert(
            format!("PG{suffix}"),
            setting(&format!("POSTGRES_{suffix}"), default),
        );
    }
    let seconds = crate::core::settings::db_probe_seconds(
        Some(&setting("DB_PROBE_TIMEOUT_SECONDS", "")), 10,
    );
    variables.insert("PGCONNECT_TIMEOUT".into(), seconds.to_string());
    let mut private = Vec::new();
    for name in ["ENCRYPTION_MASTER_KEY", "AUTH_SECRET_KEY", "POSTGRES_PASSWORD"] {
        for secret in [installed.get(name).cloned(), env::var(name).ok()]
            .into_iter()
            .flatten()
        {
            if !secret.is_empty() {
                private.push(secret);
            }
        }
    }
    variables.insert("PATH".into(), env::var("PATH").unwrap_or_default());
    Postgres::new(database, variables, private, Some("/opt/backup-clients".into()))
}
