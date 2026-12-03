//! Read-only operator proof before retiring obsolete deployment variables.

use std::{collections::BTreeMap, ffi::OsString, path::Path};

use galaris_database::{Row, Settings, query};

use super::{AUTH_SIGNING_KEY_NAME, ParameterEncryption, dbadmin, mutation};

pub const COMMAND: &str = "verify-internal-secrets";
const PROBE: &str = "galaris-internal-secrets/v1";
const VERIFIED: &str = "galaris-internal-secrets/verified/v1";
const BROWSER_TOKEN_PATH: &str = "/run/galaris-browser/token";
const LOGFIRE: &str = "LOGFIRE_TOKEN";
const PREFERENCES: &[&str] = &[
    LOGFIRE, "BROWSER_SESSION_TTL_SECONDS", "BROWSER_MAX_SESSIONS", "MESSENGER_MAX_INLINE_MB",
    "PYDANTIC_AI_BINARY_INPUT_MAX_BYTES",
];

fn browser_credential(path: &Path) -> Result<(), String> {
    let value = std::fs::read_to_string(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidData {
            "The shared browser credential is invalid"
        } else {
            "The shared browser credential is unavailable"
        }
    })?;
    let whitespace = |character: char| character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character);
    if value.trim_matches(whitespace).chars().count() < 32 {
        return Err("The shared browser credential is invalid".into());
    }
    Ok(())
}

async fn verify_parameters(database: &Settings, master: &str) -> Result<(), String> {
    let encryption = ParameterEncryption::new(master).map_err(|error| error.to_string())?;
    let mut connection = database.connect_read_only("galaris-verify-internal-secrets").await
        .map_err(|cause| format!("Connect to PostgreSQL: {}", database.scrub_secrets(&cause.replace(master, "***"))))?;
    // One read-only statement proves row presence and value from the same
    // PostgreSQL snapshot. Authenticated ciphertext is never formatted.
    let mut names = vec![AUTH_SIGNING_KEY_NAME, dbadmin::VAPID_KEYS];
    names.extend_from_slice(PREFERENCES);
    let rows = query("SELECT name,value FROM public.params WHERE name=ANY($1)")
        .bind(&names).fetch_all(&mut connection).await.map_err(|cause| {
            // A server or SQL decoder can include database values in its
            // message. Preserve the PostgreSQL cause category, not that text.
            if let Some(code) = cause.as_database_error().and_then(|error| error.code())
                .filter(|code| code.len() == 5 && code.bytes().all(|byte| byte.is_ascii_alphanumeric()))
            {
                format!("Read persistent internal parameters: PostgreSQL SQLSTATE {code}")
            } else {
                "Read persistent internal parameters: PostgreSQL query failed".into()
            }
        })?;
    let mut values = BTreeMap::<String, Option<String>>::new();
    for row in rows {
        let name = row.try_get("name").map_err(|_| "Decode persistent internal parameter name")?;
        let value = row.try_get("value").map_err(|_| "Decode persistent internal parameter value")?;
        values.insert(name, value);
    }
    let stored = |name| values.get(name).and_then(Option::as_deref);
    dbadmin::validate_signing(&encryption, stored(AUTH_SIGNING_KEY_NAME))?;
    dbadmin::validate_vapid_secret(&encryption, stored(dbadmin::VAPID_KEYS))?;
    for &name in PREFERENCES {
        let raw = values.get(name).ok_or_else(|| format!("The {name} preference has not been initialized"))?
            .as_deref();
        let decrypted;
        let preference = if name == LOGFIRE && let Some(value) = raw.filter(|value| !value.is_empty()) {
            decrypted = encryption.decrypt_credential(value)
                .map_err(|_| "The persistent LOGFIRE_TOKEN is not an authenticated encrypted parameter")?;
            Some(decrypted.as_str())
        } else {
            raw
        };
        mutation::validate_persisted_preference(name, preference)
            .map_err(|reason| format!("The {name} preference is invalid ({reason})"))?;
    }
    Ok(())
}

fn verify() -> Result<(), String> {
    let database = Settings::from_environment()?;
    let master = std::env::var("ENCRYPTION_MASTER_KEY").ok().filter(|value| !value.is_empty())
        .ok_or("The deployment encryption master key is missing or invalid")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|_| "Could not start the internal secret verification runtime")?;
    runtime.block_on(verify_parameters(&database, &master))?;
    browser_credential(Path::new(BROWSER_TOKEN_PATH))
}

pub fn run(args: Vec<OsString>) -> i32 {
    match args.as_slice() {
        [arg] if arg == "--probe" => {
            println!("{PROBE}");
            0
        }
        [] => match verify() {
            Ok(()) => {
                println!("{VERIFIED}");
                0
            }
            Err(reason) => {
                eprintln!("{COMMAND}: {reason} ({}:{})", file!(), line!());
                1
            }
        },
        _ => {
            eprintln!("Usage: galaris-runtime {COMMAND} [--probe]");
            2
        }
    }
}
