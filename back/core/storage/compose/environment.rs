use serde_json::Value;

// The release and runtime checks share the same empty-value semantics.
pub(super) const REQUIRED: &[&str] = &[
    "POSTGRES_HOST",
    "POSTGRES_PORT",
    "POSTGRES_DB",
    "POSTGRES_USER",
    "ENCRYPTION_MASTER_KEY",
];
pub(super) const MAY_BE_EMPTY: &[&str] = &[
    "POSTGRES_PASSWORD",
    "APP_ENV",
    "APP_HOST",
    "WEBRTC_TURN_MODE",
    "WEBRTC_TURN_PORT",
    "WEBRTC_TURN_TTL_SECONDS",
    "WEBRTC_ICE_URLS",
    "WEBRTC_TURN_HOST",
    "WEBRTC_TURN_RELAY_IP_RESOLVED",
    "WEBRTC_TURN_SHARED_SECRET",
];

pub(crate) fn validate_backend_environment(
    reference: &Value,
    runtime: &Value,
) -> Result<(), String> {
    for &name in REQUIRED.iter().chain(MAY_BE_EMPTY) {
        let expected = reference[name].as_str();
        if (expected.is_none_or(str::is_empty) && REQUIRED.contains(&name))
            || runtime[name] != reference[name]
        {
            return Err(format!(
                "Check {name} in the source, DbAdmin and standalone Compose settings"
            ));
        }
    }
    if reference["APP_ENV"] != "dev"
        && reference["ENCRYPTION_MASTER_KEY"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .chars()
            .count()
            < 32
    {
        return Err("ENCRYPTION_MASTER_KEY must contain at least 32 characters".into());
    }
    Ok(())
}
