//! Compile the authoritative parameter names while preserving administrator-owned values.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, alphabet, engine::general_purpose};
use galaris_database::{Row, Settings, query, query_scalar};
use galaris_dbadmin::{
    dataset_merge::{self, Counts, Dataset},
    native_data::Catalogue,
};
use serde::Deserialize;
use serde_saphyr::granit_parser::{self, Event as YamlEvent, Parser, Span, StructureStyle};
use serde_json::{Map, Number, Value};
use unicode_normalization::UnicodeNormalization;

use super::dbadmin::{DATASET as IDENTITY, VAPID_KEYS, deployment_encryption, require_existing_identities};
use super::{AUTH_SIGNING_KEY_NAME, catalogue, prompt_digest};

const DATASET: &str = "core.params.declarations";
const COMPOSE: &str = "harness.default.compose";
const LEGACY_COMPOSE: &str = "hermes.default.compose";

#[derive(Deserialize)]
pub(super) struct Declaration {
    value: Option<String>,
    #[serde(default)]
    prompt: bool,
    #[serde(default)]
    obsolete_defaults: Vec<String>,
    legacy_parameter: Option<String>,
    legacy_environment: Option<LegacyEnvironment>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyEnvironment {
    kind: LegacyKind,
    minimum: Option<Number>,
    maximum: Option<Number>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyKind {
    Integer,
    Float,
    ManagerUrl,
    LogfireToken,
    FernetKey,
}

fn python_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn trim(value: &str) -> &str {
    value.trim_matches(python_space)
}

fn unsigned(value: &str) -> Option<String> {
    // Pydantic accepts integer strings with valid separators and zero-only
    // fractions, but not exponent notation or non-ASCII digits.
    let value = value.trim();
    let value = value.strip_prefix('+').unwrap_or(value);
    let whole = match value.split_once('.') {
        Some((whole, fraction)) if !fraction.is_empty() && fraction.bytes().all(|b| b == b'0') => whole,
        Some(_) => return None,
        None => value,
    };
    if !whole.split('_').all(|segment|
        !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let digits = whole.replace('_', "");
    let canonical = digits.trim_start_matches('0');
    // Match Python's maximum of 4300 decimal digits for big integer parsing.
    if canonical.len() > 4300 {
        return None;
    }
    Some(if canonical.is_empty() { "0".into() } else { canonical.into() })
}

fn bounded_float(value: &str, minimum: f64, maximum: f64) -> Option<String> {
    let value = value.trim();
    if value.starts_with('_') || value.ends_with('_') || value.contains("__") {
        return None;
    }
    let parsed = value.replace('_', "").parse::<f64>().ok()?;
    // Both supported legacy floats have finite, positive bounds and Python's
    // str(float) representation in this range is ordinary decimal.
    (minimum..=maximum).contains(&parsed).then(|| format!("{parsed:?}"))
}

fn manager_url(value: &str) -> Option<&str> {
    // Preserve the spelling used by RuntimeSettings and validate only the
    // components checked by urllib.parse.urlsplit. Do not fetch this URL.
    let value = trim(value).trim_end_matches('/');
    if value.is_empty() {
        return Some(value);
    }
    if value.chars().any(|c| python_space(c) || c < ' ') {
        return None;
    }
    let (scheme, address) = value.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    // Empty query and fragment delimiters are accepted by the Python parser.
    let (address, fragment) = address.split_once('#').unwrap_or((address, ""));
    let (address, query) = address.split_once('?').unwrap_or((address, ""));
    if !(fragment.is_empty() && query.is_empty()) {
        return None;
    }
    let authority = address.split('/').next()?;
    for c in authority.chars().filter(|c| !matches!(c, '@' | ':' | '#' | '?')) {
        if !c.is_ascii() && std::iter::once(c).nfkc().any(|normalized| "/?#@:".contains(normalized)) {
            return None;
        }
    }
    let host_port = match authority.rsplit_once('@') {
        Some(("" | ":", host_port)) => host_port,
        Some(_) => return None,
        None => authority,
    };
    let (host, port) = if let Some(host_port) = host_port.strip_prefix('[') {
        let (host, tail) = host_port.split_once(']')?;
        if let Some(ip_future) = host.strip_prefix('v') {
            let (version, suffix) = ip_future.split_once('.')?;
            if version.is_empty() || suffix.is_empty() || !version.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
        } else {
            let (ip, zone) = host.split_once('%').unwrap_or((host, ""));
            if host.contains('%') && (zone.is_empty() || zone.contains('%')) {
                return None;
            }
            ip.parse::<std::net::Ipv6Addr>().ok()?;
        }
        let port = if tail.is_empty() { "" } else { tail.strip_prefix(':')? };
        (host, port)
    } else {
        if host_port.contains(['[', ']']) {
            return None;
        }
        host_port.split_once(':').unwrap_or((host_port, ""))
    };
    if host.is_empty() || (!port.is_empty()
        && (!port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err()))
    {
        return None;
    }
    Some(value)
}

fn fernet_key(value: &str) -> Option<String> {
    let value = trim(value).trim_end_matches('=');
    if value.is_empty() || !value.is_ascii() {
        return None;
    }
    let padded = format!("{value}{}", "=".repeat((4 - value.len() % 4) % 4));
    // Python's Fernet constructor accepts the standard and URL-safe alphabets,
    // and uses the legacy permissive base64 decoder. Keep the normalized
    // original value for downstream consumers, never a new key.
    let mut digits = String::new();
    let mut pads = 0;
    for byte in padded.bytes() {
        let digit = match byte {
            b'+' => '-',
            b'/' => '_',
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => char::from(byte),
            b'=' if digits.len() % 4 >= 2 => {
                pads += 1;
                if digits.len() % 4 + pads == 4 {
                    if digits.len() != 43 {
                        return None;
                    }
                    digits.push('=');
                    break;
                }
                continue;
            }
            _ => continue,
        };
        pads = 0;
        digits.push(digit);
        if digits.len() > 43 {
            return None;
        }
    }
    let decoder = general_purpose::GeneralPurpose::new(&alphabet::URL_SAFE,
        general_purpose::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true));
    (decoder.decode(digits).ok()?.len() == 32).then_some(padded)
}

impl LegacyEnvironment {
    fn normalize(&self, value: &str) -> Option<String> {
        match self.kind {
            LegacyKind::Integer => {
                let minimum = self.minimum.as_ref()?.as_u64()?;
                let maximum = match &self.maximum {
                    Some(maximum) => Some(maximum.as_u64()?),
                    None => None,
                };
                let canonical = unsigned(value)?;
                match canonical.parse::<u64>() {
                    Ok(parsed) if parsed >= minimum && maximum.is_none_or(|max| parsed <= max) => Some(canonical),
                    Err(_) if maximum.is_none() => Some(canonical),
                    _ => None,
                }
            }
            LegacyKind::Float => bounded_float(
                value, self.minimum.as_ref()?.as_f64()?, self.maximum.as_ref()?.as_f64()?,
            ),
            LegacyKind::ManagerUrl => manager_url(value).map(str::to_owned),
            LegacyKind::LogfireToken => {
                let value = trim(value);
                (!value.chars().any(|c| python_space(c) || c < ' ')).then(|| value.to_owned())
            }
            LegacyKind::FernetKey => fernet_key(value),
        }
    }

    fn secret(&self) -> bool {
        matches!(self.kind, LegacyKind::FernetKey | LegacyKind::LogfireToken)
    }
}

fn parse_compose(value: &str) -> Option<Value> {
    let mut options = serde_saphyr::Options::default();
    options.legacy_octal_numbers = true;
    options.reject_unsupported_tags = true;
    options.non_finite_float_policy = serde_saphyr::NonFiniteFloatPolicy::AsString;
    serde_saphyr::from_str_with_options(value, options).ok()
}

fn yaml_node_end(events: &[(YamlEvent<'_>, Span)], start: usize) -> Option<usize> {
    match events.get(start)?.0 {
        YamlEvent::Scalar(..) | YamlEvent::Alias(_) => return Some(start + 1),
        YamlEvent::MappingStart(..) | YamlEvent::SequenceStart(..) => (),
        _ => return None,
    }
    let mut depth = 1;
    for (index, (event, _)) in events.iter().enumerate().skip(start + 1) {
        match event {
            YamlEvent::MappingStart(..) | YamlEvent::SequenceStart(..) => depth += 1,
            YamlEvent::MappingEnd | YamlEvent::SequenceEnd => depth -= 1,
            _ => (),
        }
        if depth == 0 {
            return Some(index + 1);
        }
    }
    None
}

fn yaml_field(events: &[(YamlEvent<'_>, Span)], object: usize, name: &str) -> Option<(usize, usize, usize)> {
    if !matches!(events.get(object)?.0, YamlEvent::MappingStart(..)) {
        return None;
    }
    let mut key = object + 1;
    while !matches!(events.get(key)?.0, YamlEvent::MappingEnd) {
        let value = yaml_node_end(events, key)?;
        let end = yaml_node_end(events, value)?;
        if matches!(&events[key].0, YamlEvent::Scalar(text, ..) if text == name) {
            return Some((key, value, end));
        }
        key = end;
    }
    None
}

fn remove_literal_mounts(value: &str) -> Option<String> {
    let options = granit_parser::options! { emit_comments: false };
    let events = Parser::new_from_str_with_options(value, options).collect::<Result<Vec<_>, _>>().ok()?;
    let root = events.iter().position(|(event, _)| matches!(event, YamlEvent::MappingStart(..)))?;
    let (_, services, _) = yaml_field(&events, root, "services")?;
    let (_, agent, _) = yaml_field(&events, services, "agent")?;
    let (key, mounts, next) = yaml_field(&events, agent, "volumes")?;
    let start = events[key].1.start.byte_offset()?;
    let end = events.get(mounts..next)?.iter()
        .filter_map(|(_, span)| {
            let start = span.start.byte_offset()?;
            let end = span.end.byte_offset()?;
            (start != end).then_some(end)
        }).max()?;
    let before = value.get(..start)?;
    let after = value.get(end..)?;
    let YamlEvent::MappingStart(style, ..) = events[agent].0 else { return None };
    match style {
        StructureStyle::Flow => {
            if let Some(after) = after.trim_start().strip_prefix(',') {
                return Some(format!("{before}{after}"));
            }
            if let Some(before) = before.trim_end().strip_suffix(',') {
                return Some(format!("{before}{after}"));
            }
            Some(format!("{before}{after}"))
        }
        StructureStyle::Block => {
            let line_start = before.rfind('\n').map_or(0, |offset| offset + 1);
            let indent = before.get(line_start..)?;
            if !indent.bytes().all(|byte| byte == b' ') {
                return None;
            }
            let after = after.find('\n').map_or("", |offset| &after[offset + 1..]);
            let only_field = key == agent + 1 && matches!(events.get(next)?.0, YamlEvent::MappingEnd);
            let replacement = if only_field { format!("{indent}{{}}\n") } else { String::new() };
            Some(format!("{}{replacement}{after}", &before[..line_start]))
        }
    }
}

fn without_legacy_mounts(value: &str) -> Option<String> {
    // Parse only for the historical repair. Other values, including unknown
    // compositions, remain byte-for-byte unchanged.
    let mut compose = parse_compose(value)?;
    if compose.get("volumes").and_then(Value::as_object).is_some_and(|volumes| volumes.contains_key("hermes-bin")) {
        return None;
    }
    let overrides = compose.get_mut("services")?.get_mut("agent")?.as_object_mut()?;
    let mounts = overrides.get("volumes")?.as_array()?;
    let [first, second] = mounts.as_slice() else { return None };
    let pair = (first.as_str()?, second.as_str()?);
    if !matches!(pair, ("hermes-bin:/opt/hermes", "./data:/opt/data") | ("./data:/opt/data", "hermes-bin:/opt/hermes")) {
        return None;
    }
    overrides.remove("volumes");
    // Keep administrator YAML, comments, and scalars unchanged around the
    // inherited field. Validate the edit so a parsed range cannot alter an
    // adjacent setting or leave a broken alias.
    let repaired = remove_literal_mounts(value)?;
    (parse_compose(&repaired)? == compose).then_some(repaired)
}

fn rows_error(name: &str) -> String {
    format!("Invalid legacy environment preference {name}")
}

async fn synchronize(database: &Settings) -> Result<Counts, String> {
    let packaged = catalogue().map_err(|error| error.to_string())?;
    let declarations = &packaged.bootstrap;
    if !(declarations.contains_key(AUTH_SIGNING_KEY_NAME)
        && declarations.contains_key(VAPID_KEYS) && declarations.contains_key(COMPOSE))
    {
        return Err("The packaged parameter declarations miss required names".into());
    }
    let encryption = deployment_encryption()?;
    let error = |stage, error| format!("{stage}: {}", database.diagnostic(&error));
    dataset_merge::reconcile_with(database, async |tx| {
        query("LOCK TABLE public.params IN SHARE ROW EXCLUSIVE MODE").execute(&mut **tx).await
            .map_err(|cause| error("lock declared parameters", cause))?;
        // The hybrid orchestrator can report errors for independent datasets
        // after another handler fails. Never write if the required identities
        // are absent or would fail the identity bootstrap's validation.
        require_existing_identities(database, tx, &encryption).await?;
        let existing: BTreeSet<String> = query_scalar("SELECT name FROM public.params")
            .fetch_all(&mut **tx).await.map_err(|cause| error("read existing parameter names", cause))?
            .into_iter().collect();
        let mut old_names: Vec<&str> = declarations.values()
            .filter_map(|declaration| declaration.legacy_parameter.as_deref()).collect();
        old_names.push(LEGACY_COMPOSE);
        let mut previous = BTreeMap::<String, Option<String>>::new();
        for row in query("SELECT name, value FROM public.params WHERE name = ANY($1)")
            .bind(&old_names).fetch_all(&mut **tx).await
            .map_err(|cause| error("read legacy parameter names and values", cause))?
        {
            let name = row.try_get("name").map_err(|cause| error("decode legacy parameter name", cause))?;
            let value = row.try_get("value").map_err(|cause| error("decode legacy parameter value", cause))?;
            previous.insert(name, value);
        }
        let mut rows = Vec::with_capacity(declarations.len());
        for (name, declaration) in declarations {
            let mut value = declaration.value.clone();
            if !existing.contains(name) {
                if let Some(legacy) = declaration.legacy_parameter.as_ref()
                    && let Some(previous) = previous.get(legacy)
                {
                    value.clone_from(previous);
                }
                if name == COMPOSE && let Some(Some(compose)) = previous.get(LEGACY_COMPOSE) {
                    value = Some(compose.clone());
                }
                if let Some(legacy) = declaration.legacy_environment.as_ref() {
                    // Presence (including a NULL reset) wins. Never read or
                    // validate the deployed environment for an existing row.
                    match std::env::var(name) {
                        Ok(raw) if !trim(&raw).is_empty() => {
                            let normalized = legacy.normalize(&raw).ok_or_else(|| rows_error(name))?;
                            value = if legacy.secret() && !normalized.is_empty() {
                                Some(encryption.0.encrypt(normalized.as_bytes()))
                            } else {
                                Some(normalized)
                            };
                        }
                        Err(std::env::VarError::NotUnicode(_)) => return Err(rows_error(name)),
                        _ => (),
                    }
                }
            }
            rows.push(Map::from_iter([
                ("name".into(), Value::from(name.clone())),
                ("value".into(), Value::from(value)),
            ]));
        }
        Ok(Dataset {
            table: "params".into(), natural_key: vec!["name".into()], rows,
            update_columns: Some(Vec::new()), update_only_null: false, delete_missing: true,
        })
    }, async |tx| {
        let compose: Option<String> = query_scalar("SELECT value FROM public.params WHERE name = $1")
            .bind(COMPOSE).fetch_one(&mut **tx).await.map_err(|cause| error("read shared Compose parameter", cause))?;
        if let Some(repaired) = compose.as_deref().and_then(without_legacy_mounts) {
            query("UPDATE public.params SET value = $2 WHERE name = $1")
                .bind(COMPOSE).bind(&repaired).execute(&mut **tx).await
                .map_err(|cause| error("repair inherited Compose parameter mounts", cause))?;
        }
        for (name, declaration) in declarations {
            if !declaration.obsolete_defaults.is_empty() {
                query("UPDATE public.params SET value = $2 WHERE name = $1 AND value = ANY($3) AND value IS DISTINCT FROM $2")
                    .bind(name).bind(&declaration.value).bind(&declaration.obsolete_defaults).execute(&mut **tx).await
                    .map_err(|cause| error("advance obsolete size parameter default", cause))?;
            }
            if declaration.prompt {
                let default = packaged.parameters.get(name).and_then(|param| param.default_for(name)).unwrap_or("");
                let digest = prompt_digest(name, default);
                query("UPDATE public.params SET default_digest = $2 WHERE name = $1 AND
                       (value IS NULL OR default_digest IS NULL) AND default_digest IS DISTINCT FROM $2")
                    .bind(name).bind(&digest).execute(&mut **tx).await
                    .map_err(|cause| error("advance parameter prompt baseline", cause))?;
            }
        }
        Ok(())
    }).await
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_dataset("core.params", DATASET, &[IDENTITY], true, synchronize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_declarations_decode_and_cover_public_parameters() {
        let packaged: super::super::Catalogue = serde_json::from_str(include_str!("native_catalog.json"))
            .unwrap_or_else(|error| panic!("invalid packaged parameter shape at {}:{}: {error}",
                error.line(), error.column()));
        assert!(packaged.parameters.keys().all(|name| packaged.bootstrap.contains_key(name)));
        assert!(packaged.bootstrap.contains_key(AUTH_SIGNING_KEY_NAME));
        assert!(packaged.bootstrap.contains_key(VAPID_KEYS));
        let legacy = packaged.bootstrap["MESSENGER_MAX_INLINE_MB"].legacy_environment.as_ref().unwrap();
        assert_eq!(legacy.normalize("8e0").as_deref(), Some("8.0"));
    }

    #[test]
    fn legacy_compose_repair_only_removes_the_inherited_field() {
        let input = "services:\n  agent:\n    # réglages\n    volumes:\n      - ./data:/opt/data\n      - hermes-bin:/opt/hermes\n    environment: { ENABLED: 'yes', OCTAL: 0644 }\n";
        assert_eq!(without_legacy_mounts(input).unwrap(),
            "services:\n  agent:\n    # réglages\n    environment: { ENABLED: 'yes', OCTAL: 0644 }\n");
        let flow = "services: { agent: { environment: {}, volumes: ['./data:/opt/data', 'hermes-bin:/opt/hermes'] } }";
        assert_eq!(parse_compose(&without_legacy_mounts(flow).unwrap()).unwrap(),
            serde_json::json!({"services": {"agent": {"environment": {}}}}));
        let sole = "services:\n  agent:\n    volumes:\n      - ./data:/opt/data\n      - hermes-bin:/opt/hermes\n";
        assert_eq!(parse_compose(&without_legacy_mounts(sole).unwrap()).unwrap(),
            serde_json::json!({"services": {"agent": {}}}));
        let declared = format!("{sole}volumes: {{ hermes-bin: {{}} }}\n");
        assert!(without_legacy_mounts(&declared).is_none());
    }
}
