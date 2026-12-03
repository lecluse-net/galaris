//! Resolve the effective global part of one Service account parameter.
//!
//! Do not return credentials to the caller. Directory lookups only need to
//! know whether the global value matches the canonical account identifier.

use std::borrow::Cow;

pub use fernet::Fernet;
use galaris_database::{Error, Postgres, Row, Transaction, query};
use serde_json::Value;

use crate::protocol_catalogue::{catalogue, truthy};
use crate::standard_dbadmin::{INDEXING, file_indexing_modes};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlobalMatch {
    pub matches: bool,
    pub forced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Known(GlobalMatch),
    Delegate,
}

struct Service<'a> {
    schema: &'a Value,
    messenger: &'a Value,
    mail: &'a Value,
    calendar: &'a Value,
    rest: &'a Value,
    files: &'a Value,
    listener: &'a Value,
    mcp: &'a Value,
}

fn mentions(config: &Value, name: &str, reference: &str, literals: bool) -> bool {
    match config {
        Value::String(value) => (literals && value == name) || value.contains(reference),
        Value::Array(values) => values
            .iter()
            .any(|value| mentions(value, name, reference, literals)),
        Value::Object(values) => values
            .values()
            .any(|value| mentions(value, name, reference, literals)),
        _ => false,
    }
}

fn auth_field<'a>(auth: &'a Value, field: &str, default: &'a str) -> &'a str {
    auth[field].as_str().unwrap_or(default)
}

fn preserve(service: &Service<'_>, name: &str, original: bool) -> bool {
    let reference = format!("${{connection:{name}}}");
    let auth = &service.mcp["auth"];
    let mode = auth_field(auth, "type", "none");
    let basic = mode == "basic"
        && (name == auth_field(auth, "login_param", "login")
            || name == auth_field(auth, "password_param", "password"));
    let token_ref = (matches!(mode, "bearer" | "header")
        || (mode != "oauth" && truthy(&auth["url_param"])))
        && auth["param"].as_str() == Some(name);
    [service.messenger, service.files, service.listener]
        .iter()
        .any(|config| mentions(config, name, &reference, true))
        || mentions(service.mcp, name, &reference, false)
        || (original && mentions(service.rest, name, &reference, false))
        || basic
        || token_ref
}

fn mcp_secret(config: &Value, name: &str) -> bool {
    let auth = &config["auth"];
    let mode = auth_field(auth, "type", "none");
    if mode == "basic" {
        return name == auth_field(auth, "password_param", "password");
    }
    (matches!(mode, "bearer" | "header" | "oauth") || truthy(&auth["url_param"]))
        && auth["param"].as_str() == Some(name)
}

struct Definition<'a> {
    kind: &'a str,
    description: Option<&'a str>,
    builtin: bool,
}

fn parameter_kind<'a>(service: &'a Service<'a>, name: &str) -> Result<Option<&'a str>, ()> {
    if !service.schema["params"].is_null() && !service.schema["params"].is_object() {
        return Err(());
    }
    let stored = &service.schema["params"][name];
    let original = if stored.is_object() {
        Some(Definition {
            kind: stored["type"].as_str().unwrap_or("string"),
            description: stored["description"].as_str(),
            builtin: truthy(&stored["builtin"]),
        })
    } else if stored.is_null() {
        None
    } else {
        return Err(());
    };
    let mut definition = original.as_ref().map(|d| d.kind);
    let mut description = original
        .as_ref()
        .and_then(|d| d.description)
        .map(str::to_owned);
    let mut builtin = original.as_ref().is_some_and(|d| d.builtin);
    let kept = preserve(service, name, original.is_some());
    let catalogue = catalogue().map_err(|_| ())?;
    for (protocol, config, spec) in [
        ("mail", service.mail, &catalogue.mail),
        ("calendar", service.calendar, &catalogue.calendar),
    ] {
        let desc = |key: &str| format!("services.connectionParamDescriptions.{protocol}.{key}");
        let declared = spec.parameters
            .iter()
            .find(|definition| definition.name == name)
            .map(|definition| definition.kind.as_str());
        if builtin
            && !kept
            && description.as_ref().is_some_and(|description| {
                spec.parameters.iter().any(|definition| *description == desc(&definition.name))
            })
        {
            definition = None;
            description = None;
            builtin = false;
        }
        if config.is_null() {
            if let Some(kind) = declared {
                if kept && definition.is_none() {
                    definition = Some(kind);
                    description = Some(desc(name));
                    builtin = true;
                } else if !kept && description.as_deref() == Some(desc(name).as_str()) {
                    definition = None;
                    description = None;
                    builtin = false;
                }
            }
            continue;
        }
        if !config.is_object() {
            return Err(());
        }
        let settings = truthy(&config["settings"]);
        let mapping = truthy(&config["param_map"]);
        if !settings
            && !spec.bindings.iter().any(|binding| binding.legacy_parameter == name)
            && let Some(kind) = declared
        {
            definition = Some(kind);
            description = Some(desc(name));
            builtin = true;
        }
        for binding in &spec.bindings {
            let role = binding.role.as_str();
            let legacy = binding.legacy_parameter.as_str();
            let target = config["param_map"][role]
                .as_str()
                .unwrap_or(if !settings && !mapping { legacy } else { "" });
            if target != name
                || (role == "poll_interval_minutes" && !truthy(&config["param_map"][role]))
                || (protocol == "calendar" && !mapping)
            {
                continue;
            }
            let Some(kind) = spec.parameters.iter().find(|definition| definition.name == legacy)
                .map(|definition| definition.kind.as_str()) else {
                return Err(());
            };
            if definition
                .or_else(|| original.as_ref().map(|d| d.kind))
                .is_some_and(|current| current != kind)
                || (definition.is_none() && original.is_none() && (settings || mapping))
            {
                return Err(());
            }
            if definition.is_none() {
                definition = Some(kind);
                description = Some(desc(legacy));
                builtin = true;
            }
        }
    }
    Ok(definition.map(|kind| {
        if mcp_secret(service.mcp, name) {
            "password"
        } else {
            kind
        }
    }))
}

fn matches_value(stored: &str, secret: bool, key: Option<&Fernet>, matches: impl FnOnce(&str) -> bool) -> Option<bool> {
    let value = if secret {
        let key = key?;
        // Historical tokens can contain whitespace that Python's decoder ignored.
        let token = if stored.bytes().any(|byte| byte.is_ascii_whitespace()) {
            Cow::Owned(
                stored
                    .chars()
                    .filter(|ch| !ch.is_ascii_whitespace())
                    .collect::<String>(),
            )
        } else {
            Cow::Borrowed(stored)
        };
        match key.decrypt(&token) {
            Ok(value) => Cow::Owned(String::from_utf8(value).ok()?),
            Err(_) => Cow::Borrowed(stored), // A pre-encryption plaintext setting.
        }
    } else {
        Cow::Borrowed(stored)
    };
    Some(matches(&value))
}

/// Read the declared and configured value in the caller's transaction.
pub async fn global_match(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    name: &str,
    wanted: &str,
    key: Option<&Fernet>,
) -> Result<Resolution, Error> {
    global_matches_with(tx, id, name, key, |configured| configured == wanted).await
}

/// Compare a single effective value inside the owner, for protocols with
/// more than one spelling of the same identity. Return only the match flags.
pub async fn global_matches_with(
    tx: &mut Transaction<'_, Postgres>,
    id: i32,
    name: &str,
    key: Option<&Fernet>,
    matches: impl FnOnce(&str) -> bool,
) -> Result<Resolution, Error> {
    let local = Resolution::Known(GlobalMatch::default());
    if name == "services.management_scope" {
        return Ok(local);
    }
    let row = query(
        "SELECT s.code, s.connection_schema, s.messenger_config, s.mail_config, s.calendar_config, s.rest_config,
                s.file_share_config, s.listener_config, s.mcp_config, s.global_params->$2::text AS setting
         FROM public.services s WHERE s.id = $1 AND jsonb_typeof(s.global_params->$2::text->'value') = 'string'
           AND s.global_params->$2::text->>'value' <> ''",
    )
    .bind(id).bind(name).fetch_optional(&mut **tx).await?;
    let Some(row) = row else {
        return Ok(local);
    };
    let field = |name| -> Result<Value, Error> {
        Ok(row
            .try_get::<Option<Value>, _>(name)?
            .unwrap_or(Value::Null))
    };
    let setting = field("setting")?;
    let Some(stored) = setting["value"].as_str() else {
        return Ok(local);
    };
    let (schema, messenger, mail, calendar, rest, files, listener, mcp) = (
        field("connection_schema")?,
        field("messenger_config")?,
        field("mail_config")?,
        field("calendar_config")?,
        field("rest_config")?,
        field("file_share_config")?,
        field("listener_config")?,
        field("mcp_config")?,
    );
    let service = Service {
        schema: &schema,
        messenger: &messenger,
        mail: &mail,
        calendar: &calendar,
        rest: &rest,
        files: &files,
        listener: &listener,
        mcp: &mcp,
    };
    let kind = if name == INDEXING {
        // The standard parameter overrides any stored or MCP type. Where
        // indexing is unavailable its residual global setting is ignored.
        match file_indexing_modes(row.try_get("code")?, &files, !mail.is_null()) {
            Ok(modes) if modes.len() > 1 => "string",
            Ok(_) => return Ok(local),
            Err(_) => return Ok(Resolution::Delegate),
        }
    } else {
        match parameter_kind(&service, name) {
            Ok(Some(kind)) => kind,
            Ok(None) => return Ok(local),
            Err(()) => return Ok(Resolution::Delegate),
        }
    };
    let Some(matches) = matches_value(stored, kind == "password", key, matches) else {
        return Ok(Resolution::Delegate);
    };
    Ok(Resolution::Known(GlobalMatch {
        matches,
        forced: truthy(&setting["forced"]),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn service<'a>(schema: &'a Value, mcp: &'a Value) -> Service<'a> {
        Service {
            schema,
            messenger: &Value::Null,
            mail: &Value::Null,
            calendar: &Value::Null,
            rest: &Value::Null,
            files: &Value::Null,
            listener: &Value::Null,
            mcp,
        }
    }

    #[test]
    fn declaration_and_effective_mcp_secret_type_are_distinct() {
        let schema = json!({"params":{"mapped":{"type":"string"}}});
        let mcp = json!({"auth":{"type":"basic","password_param":"mapped"}});
        let service = service(&schema, &mcp);
        assert_eq!(parameter_kind(&service, "mapped"), Ok(Some("password")));
        assert_eq!(parameter_kind(&service, "password"), Ok(None));
    }

    #[test]
    fn legacy_plaintext_and_authenticated_ciphertext_use_the_declared_type() {
        let key = Fernet::new("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap();
        let token = key.encrypt(b"synthetic-account");
        assert_eq!(
            matches_value(&token, true, Some(&key), |value| value == "synthetic-account"),
            Some(true)
        );
        assert_eq!(
            matches_value(&token, false, Some(&key), |value| value == "synthetic-account"),
            Some(false)
        );
        assert_eq!(
            matches_value("synthetic-account", true, Some(&key), |value| value == "synthetic-account"),
            Some(true)
        );
    }
}
