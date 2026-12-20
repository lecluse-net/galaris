//! ServiceCreate validation at the portable catalogue boundary.
//!
//! The Python API can still build its typed ServiceCreate projection from the
//! accepted object. Archive admission and publication do not depend on it.

use std::collections::{BTreeSet, HashSet};
use std::net::Ipv6Addr;

use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

#[path = "catalog_icon.rs"]
mod icon;

type Result<T> = std::result::Result<T, &'static str>;

const INVALID: &str = "Invalid Service catalogue definition";

#[derive(Clone, Copy)]
struct Fields<'a>(&'a Map<String, Value>);

impl<'a> Fields<'a> {
    fn new(value: &'a Value) -> Result<Self> {
        value.as_object().map(Self).ok_or(INVALID)
    }

    fn required(self, name: &str) -> Result<&'a Value> {
        self.0.get(name).ok_or(INVALID)
    }

    fn optional(self, name: &str) -> Option<&'a Value> {
        self.0.get(name).filter(|value| !value.is_null())
    }

    fn text(self, name: &str) -> Result<&'a str> {
        self.required(name)?.as_str().ok_or(INVALID)
    }

    fn text_default(self, name: &str, default: &'a str) -> Result<&'a str> {
        self.0
            .get(name)
            .map_or(Ok(default), |value| value.as_str().ok_or(INVALID))
    }

    fn strings(self, required: &[&str], defaulted: &[&str], nullable: &[&str]) -> Result<()> {
        for name in required {
            self.text(name)?;
        }
        for name in defaulted {
            self.text_default(name, "")?;
        }
        for name in nullable {
            if self.optional(name).is_some() {
                self.text(name)?;
            }
        }
        Ok(())
    }

    fn only(self, allowed: &[&str]) -> Result<()> {
        check(self.0.keys().all(|name| allowed.contains(&name.as_str())))
    }

    fn object_default(self, name: &str) -> Result<Option<Self>> {
        self.0.get(name).map(Self::new).transpose()
    }

    fn string_map(self, name: &str) -> Result<Option<Self>> {
        let fields = self.object_default(name)?;
        check(fields.is_none_or(|fields| fields.0.values().all(Value::is_string)))?;
        Ok(fields)
    }

    fn string_list(self, name: &str) -> Result<()> {
        self.0.get(name).map_or(Ok(()), |value| {
            check(
                value
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string)),
            )
        })
    }

    fn integer(self, name: &str, min: i64, max: i64) -> Result<()> {
        self.0.get(name).map_or(Ok(()), |value| {
            check(int(value).is_some_and(|value| (min..=max).contains(&value)))
        })
    }
}

fn check(condition: bool) -> Result<()> {
    if condition { Ok(()) } else { Err(INVALID) }
}

fn whitespace(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
}

fn decimal_digit(character: char) -> bool {
    character.general_category() == GeneralCategory::DecimalNumber
}

fn signed_digits(value: &str, is_digit: impl Fn(char) -> bool) -> bool {
    let value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut previous_digit = false;
    for character in value.chars() {
        if is_digit(character) {
            previous_digit = true;
        } else if character == '_' && previous_digit {
            previous_digit = false;
        } else {
            return false;
        }
    }
    previous_digit
}

fn number_text(value: &str) -> Option<String> {
    let value = value.trim();
    let value = match value.split_once('.') {
        Some((integer, fraction))
            if !fraction.is_empty() && fraction.bytes().all(|b| b == b'0') =>
        {
            integer
        }
        Some(_) => return None,
        None => value,
    };
    signed_digits(value, |character| character.is_ascii_digit()).then(|| value.replace('_', ""))
}

// Pydantic's non-strict integer and boolean fields admit their conventional
// lexical forms. Fixed option values, in contrast, are stored as given.
pub(crate) fn int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(value) => Some(i64::from(*value)),
        Value::Number(number) => number.as_i64().or_else(|| {
            let value = number.as_f64()?;
            (number.is_f64()
                && value.fract() == 0.0
                && value >= i64::MIN as f64
                && value < -(i64::MIN as f64))
                .then_some(value as i64)
        }),
        Value::String(value) => number_text(value)?.parse().ok(),
        _ => None,
    }
}

fn integer_like(value: &Value) -> bool {
    match value {
        Value::Number(number) if !number.is_f64() => true,
        Value::String(value) => number_text(value)
            .is_some_and(|value| value.strip_prefix(['+', '-']).unwrap_or(&value).len() <= 4300),
        _ => int(value).is_some(),
    }
}

fn boolean(value: &Value) -> bool {
    match value {
        Value::Bool(_) => true,
        Value::Number(value) => matches!(value.as_f64(), Some(0.0 | 1.0)),
        Value::String(value) => matches!(
            value.to_ascii_lowercase().as_str(),
            "0" | "1" | "off" | "on" | "f" | "t" | "false" | "true" | "n" | "y" | "no" | "yes"
        ),
        _ => false,
    }
}

fn length(value: &str, min: usize, max: usize) -> Result<()> {
    check((min..=max).contains(&value.chars().count()))
}

fn version(value: &str) -> Result<()> {
    let parts: Vec<_> = value.split('.').collect();
    check(
        parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(decimal_digit)),
    )
}

fn catalog(fields: Fields<'_>) -> Result<()> {
    check(fields.0.get("format_version").is_none_or(|value| {
        integer_like(value)
            && match value {
                Value::String(value) => number_text(value).is_some_and(|n| {
                    !n.starts_with('-') && n.bytes().any(|b| (b'1'..=b'9').contains(&b))
                }),
                Value::Number(value) if !value.is_f64() => value.as_u64().is_some_and(|n| n >= 1),
                _ => int(value).is_some_and(|value| value >= 1),
            }
    }))?;
    version(fields.text("version")?)?;
    version(fields.text_default("minimum_galaris_version", "0.1.0")?)?;
    fields.string_map("summary")?;
    length(fields.text_default("documentation", "")?, 0, 2048)?;
    length(fields.text_default("icon_credit", "")?, 0, 1024)?;
    for (name, max) in [("plugin_code", 100), ("plugin_version", 32)] {
        if fields.optional(name).is_some() {
            length(fields.text(name)?, 0, max)?;
        }
    }
    Ok(())
}

fn capability_selections(value: &Value) -> Result<()> {
    let values = value.as_array().ok_or(INVALID)?;
    check(values.len() <= 100)?;
    let mut seen = HashSet::new();
    for value in values {
        let value = value.as_str().ok_or(INVALID)?.trim_matches(whitespace);
        length(value, 1, 255)?;
        check(seen.insert(value.rsplit('.').next().unwrap_or(value)))?;
    }
    Ok(())
}

fn connection_schema(fields: Fields<'_>) -> Result<()> {
    if let Some(params) = fields.object_default("params")? {
        for value in params.0.values() {
            let param = Fields::new(value)?;
            param.strings(
                &[],
                &["type", "widget", "default", "description", "label"],
                &[],
            )?;
            check(
                ["required", "builtin"]
                    .iter()
                    .all(|name| param.0.get(*name).is_none_or(boolean)),
            )?;
            check(param.optional("order").is_none_or(integer_like))?;
            if let Some(options) = param.0.get("options") {
                let options = options.as_array().ok_or(INVALID)?;
                let kind = param.text_default("type", "string")?;
                let default = param.text_default("default", "")?;
                let mut values = HashSet::new();
                for option in options {
                    let option = Fields::new(option)?;
                    option.strings(&["value"], &["label"], &[])?;
                    let value = option.text("value")?;
                    check(
                        matches!(kind, "string" | "integer")
                            && values.insert(value)
                            && !value.trim_matches(whitespace).is_empty()
                            && (kind != "integer"
                                || signed_digits(value.trim_matches(whitespace), decimal_digit)),
                    )?;
                }
                check(options.is_empty() || default.is_empty() || values.contains(default))?;
            }
        }
    }
    Ok(())
}

fn mcp(fields: Fields<'_>) -> Result<()> {
    check(matches!(fields.text("type")?, "sse" | "http" | "stdio"))?;
    fields.strings(&[], &[], &["url", "command"])?;
    fields.string_list("args")?;
    fields.string_map("env")?;
    fields.string_map("headers")?;
    check(fields.0.get("timeout").is_none_or(integer_like))?;
    if let Some(auth) = fields.object_default("auth")? {
        auth.strings(
            &[],
            &["header_name", "login_param", "password_param"],
            &["param", "token_static", "url_param"],
        )?;
        let kind = auth.text_default("type", "none")?;
        check(matches!(
            kind,
            "oauth" | "bearer" | "header" | "basic" | "none"
        ))?;
        check(fields.text("type")? != "stdio" || kind != "oauth")?;
    }
    Ok(())
}

fn parameter_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&byte))
}

fn transport_header(name: &str) -> bool {
    ["host", "content-length", "transfer-encoding", "connection"]
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

fn valid_ip_literal(address: &str) -> bool {
    let (base, zone) = address
        .split_once('%')
        .map_or((address, None), |(base, zone)| (base, Some(zone)));
    if base.parse::<Ipv6Addr>().is_ok() {
        return zone.is_none_or(|zone| !zone.is_empty() && !zone.contains('%'));
    }
    address
        .strip_prefix('v')
        .and_then(|value| value.split_once('.'))
        .is_some_and(|(version, address)| {
            !version.is_empty()
                && version.bytes().all(|b| b.is_ascii_hexdigit())
                && !address.is_empty()
        })
}

fn valid_port(port: &str) -> bool {
    port.is_empty()
        || (port.bytes().all(|byte| byte.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|port| port > 0))
}

fn rest_url(url: &str) -> bool {
    let Some((scheme, remainder)) = url.split_once("://") else {
        return false;
    };
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || url.contains('\\')
        || url.chars().any(whitespace)
    {
        return false;
    }
    let (url, fragment) = remainder.split_once('#').unwrap_or((remainder, ""));
    let (url, query) = url.split_once('?').unwrap_or((url, ""));
    let authority = url.split('/').next().unwrap_or_default();
    if !fragment.is_empty()
        || !query.is_empty()
        || authority.contains('@')
        || authority.nfkc().any(|c| matches!(c, '@' | '/' | '?' | '#'))
    {
        return false;
    }
    if let Some(literal) = authority.strip_prefix('[') {
        let Some((address, remaining)) = literal.split_once(']') else {
            return false;
        };
        return valid_ip_literal(address)
            && (remaining.is_empty() || remaining.strip_prefix(':').is_some_and(valid_port));
    }
    if authority.contains(['[', ']']) {
        return false;
    }
    let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
    !host.is_empty() && !host.nfkc().any(|c| c == ':') && valid_port(port)
}

fn rest(fields: Fields<'_>) -> Result<()> {
    fields.only(&[
        "base_url",
        "auth",
        "header_params",
        "timeout",
        "max_response_bytes",
        "effect_receipt",
    ])?;
    let url = fields.text("base_url")?;
    length(url, 1, 2048)?;
    check(
        url.strip_prefix("${connection:")
            .and_then(|value| value.strip_suffix('}'))
            .is_some_and(parameter_name)
            || rest_url(url),
    )?;
    fields.integer("timeout", 1, 300)?;
    fields.integer("max_response_bytes", 1, 16_777_216)?;
    check(
        fields
            .optional("effect_receipt")
            .is_none_or(|value| value.as_str() == Some("n8n_data_table_insert")),
    )?;
    if let Some(headers) = fields.string_map("header_params")? {
        check(
            headers
                .0
                .keys()
                .all(|name| header_name(name) && !transport_header(name)),
        )?;
    }
    if let Some(auth) = fields.object_default("auth")? {
        auth.only(&[
            "type",
            "param",
            "header_name",
            "query_name",
            "login_param",
            "password_param",
        ])?;
        auth.strings(&[], &["param", "login_param", "password_param"], &[])?;
        let kind = auth.text_default("type", "none")?;
        let header = auth.text_default("header_name", "X-API-Key")?;
        let query = auth.text_default("query_name", "api_key")?;
        check(
            matches!(kind, "none" | "bearer" | "header" | "basic" | "query")
                && header_name(header)
                && (kind != "header" || !transport_header(header))
                && (kind != "query" || parameter_name(query)),
        )?;
    }
    Ok(())
}

pub(crate) fn rest_parameter_references(value: &Value) -> Result<BTreeSet<String>> {
    let fields = Fields::new(value)?;
    rest(fields)?;
    let mut names = BTreeSet::new();
    if let Some(headers) = fields.string_map("header_params")? {
        names.extend(
            headers
                .0
                .values()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    if let Some(name) = fields
        .text("base_url")?
        .strip_prefix("${connection:")
        .and_then(|value| value.strip_suffix('}'))
    {
        names.insert(name.to_owned());
    }
    if let Some(auth) = fields.object_default("auth")? {
        match auth.text_default("type", "none")? {
            "none" => (),
            "basic" => {
                names.insert(auth.text_default("login_param", "login")?.to_owned());
                names.insert(auth.text_default("password_param", "password")?.to_owned());
            }
            _ => {
                names.insert(auth.text_default("param", "api_token")?.to_owned());
            }
        }
    }
    Ok(names)
}

fn named_service(value: &str) -> Result<()> {
    let folded: String = value.nfkc().flat_map(char::to_lowercase).collect();
    // The full fold adds 'ss' for sharp S, which can finish the reserved name.
    check(!folded.replace('ß', "ss").contains("galaris"))
}

pub(crate) fn validate(value: &Value) -> Result<()> {
    let service = Fields::new(value)?;
    service.strings(&["code", "label"], &["description"], &[])?;
    named_service(service.text("code")?)?;
    named_service(service.text("label")?)?;
    if let Some(value) = service.optional("icon") {
        validate_icon(value)?;
    }
    if let Some(value) = service.optional("catalog") {
        catalog(Fields::new(value)?)?;
    }
    if let Some(value) = service.optional("capabilities") {
        capability_selections(value)?;
    }
    if let Some(value) = service.optional("mcp_config") {
        mcp(Fields::new(value)?)?;
    }
    if let Some(value) = service.optional("rest_config") {
        rest(Fields::new(value)?)?;
    }
    if let Some(value) = service.optional("file_share_config") {
        let fields = Fields::new(value)?;
        fields.strings(&["service", "base_url"], &[], &[])?;
        fields.string_map("param_map")?;
    }
    if let Some(value) = service.optional("messenger_config") {
        let fields = Fields::new(value)?;
        fields.text("service")?;
        fields.string_map("settings")?;
        fields.string_map("param_map")?;
    }
    if let Some(value) = service.optional("listener_config") {
        Fields::new(value)?.strings(&["connection_key"], &[], &["url", "token"])?;
    }
    for name in ["mail_config", "calendar_config", "carddav_config"] {
        if let Some(value) = service.optional(name) {
            let fields = Fields::new(value)?;
            fields.only(&["settings", "param_map"])?;
            fields.string_map("settings")?;
            fields.string_map("param_map")?;
        }
    }
    if let Some(fields) = service.object_default("connection_schema")? {
        connection_schema(fields)?;
    }
    if let Some(value) = service.optional("work_config") {
        Fields::new(value)?.strings(&[], &[], &["label", "objective"])?;
    }
    Ok(())
}

pub(crate) fn validate_icon(value: &Value) -> Result<()> {
    icon::validate(value)
}

/// Historic picker metadata is deliberately sparse. Unknown extensions
/// remain readable by their caller, but must never enter shared memory.
pub(super) fn shareable_option(value: &Value) -> Result<()> {
    let fields = Fields::new(value)?;
    if let Some(icon) = fields.optional("icon") {
        validate_icon(icon)?;
    }
    fields.string_list("capabilities")?;
    check(value["global_params"].as_object().is_some_and(Map::is_empty))?;
    for kind in [
        &value["mcp_config"]["type"],
        &value["mcp_config"]["auth"]["type"],
        &value["calendar_config"]["settings"]["source_kind"],
        &value["calendar_config"]["settings"]["auth_type"],
    ] {
        check(kind.is_null() || kind.is_string())?;
    }
    let schema = Fields::new(&value["connection_schema"])?;
    schema.only(&["params"])?;
    connection_schema(schema)?;
    if let Some(params) = schema.object_default("params")? {
        for value in params.0.values() {
            let param = Fields::new(value)?;
            param.only(&[
                "type", "widget", "default", "label", "description", "order", "required", "builtin", "options",
            ])?;
            if param.optional("type").is_some_and(|kind| kind == "password") {
                check(param.text_default("default", "")?.is_empty())?;
            }
            if let Some(options) = param.optional("options") {
                for option in options.as_array().ok_or(INVALID)? {
                    Fields::new(option)?.only(&["label", "value"])?;
                }
            }
        }
    }
    Ok(())
}
