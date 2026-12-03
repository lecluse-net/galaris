//! Decode portable Service catalogue definitions at the boundary that admits them.

use std::{
    collections::HashSet,
    io::{BufRead, Write},
};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};
use serde_saphyr::{
    DuplicateKeyPolicy, MergeKeyPolicy, NonFiniteFloatPolicy, budget, from_str_with_options,
    options,
};

#[path = "catalog_validation.rs"]
pub(crate) mod validation;

const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_BATCH: usize = 16;
const MAX_ENTRIES: usize = 100;

fn document(source: &str, signed: bool) -> Result<Value, &'static str> {
    if source.len() > MAX_FILE_BYTES {
        return Err("Service catalogue YAML is too large");
    }
    let options = options! {
        budget: budget! {
            max_events: 4096,
            max_depth: 16,
            max_documents: 1,
            max_aliases: if signed { 0 } else { 32 },
            max_anchors: if signed { 4096 } else { 64 },
            max_recorded_anchor_bytes: MAX_FILE_BYTES,
        },
        duplicate_keys: if signed { DuplicateKeyPolicy::Error } else { DuplicateKeyPolicy::LastWins },
        merge_keys: if signed { MergeKeyPolicy::Error } else { MergeKeyPolicy::Merge },
        legacy_octal_numbers: true,
        reject_unsupported_tags: true,
        non_finite_float_policy: NonFiniteFloatPolicy::Reject,
        with_snippet: false,
    };
    from_str_with_options(source, options).map_err(|_| "Invalid Service catalogue YAML")
}

fn has_value(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
        Some(_) => true,
    }
}

pub(crate) fn portable(preset: &Value) -> Result<(), &'static str> {
    if preset.get("catalog").and_then(Value::as_object).is_none() {
        return Err("Missing Service catalogue metadata");
    }
    if let Some(mcp) = preset.get("mcp_config")
        && (mcp.get("type").and_then(Value::as_str) == Some("stdio")
            || has_value(mcp.get("headers"))
            || has_value(mcp.get("env"))
            || has_value(mcp.pointer("/auth/token_static")))
    {
        return Err("Catalogue presets cannot distribute commands or literal credentials");
    }
    if has_value(preset.pointer("/listener_config/token"))
        || preset
            .pointer("/connection_schema/params")
            .and_then(Value::as_object)
            .is_some_and(|params| {
                params.values().any(|param| {
                    param.get("type").and_then(Value::as_str) == Some("password")
                        && has_value(param.get("default"))
                })
            })
    {
        return Err("Catalogue presets cannot distribute credentials");
    }
    Ok(())
}

pub fn parse_plugin_preset(
    source: &str,
    code: &str,
    plugin: &str,
    version: &str,
) -> Result<Value, &'static str> {
    let mut preset = document(source, true)?;
    portable(&preset)?;
    if preset.get("code").and_then(Value::as_str) != Some(code) {
        return Err("Service preset code differs from the signed declaration");
    }
    let metadata = preset
        .get_mut("catalog")
        .and_then(Value::as_object_mut)
        .ok_or("Missing Service catalogue metadata")?;
    if has_value(metadata.get("plugin_code")) || has_value(metadata.get("plugin_version")) {
        return Err("Service preset declares its own plugin provenance");
    }
    metadata.insert("plugin_code".to_owned(), Value::String(plugin.to_owned()));
    metadata.insert(
        "plugin_version".to_owned(),
        Value::String(version.to_owned()),
    );
    validation::validate(&preset)?;
    Ok(preset)
}

pub(crate) fn filenames(source: &str) -> Result<Vec<String>, &'static str> {
    let index = document(source, false)?;
    if index.get("format_version").and_then(Value::as_u64) != Some(1) {
        return Err("Unsupported Service catalogue index");
    }
    let names = index
        .get("services")
        .and_then(Value::as_array)
        .filter(|names| (1..=MAX_ENTRIES).contains(&names.len()))
        .ok_or("Invalid Service catalogue index")?;
    let mut seen = HashSet::new();
    names
        .iter()
        .map(|name| {
            let name = name.as_str().ok_or("Invalid Service filename")?;
            let code = name
                .strip_suffix(".yaml")
                .ok_or("Invalid Service filename")?;
            if !code.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                || !code
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || !seen.insert(name)
            {
                return Err("Invalid or duplicate Service filename");
            }
            Ok(name.to_owned())
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Request {
    Index { size: usize },
    Presets { sizes: Vec<usize> },
}

fn yaml(input: &mut impl BufRead, size: usize) -> Result<String, &'static str> {
    if size > MAX_FILE_BYTES {
        return Err("Service catalogue YAML is too large");
    }
    let mut bytes = vec![0; size];
    input
        .read_exact(&mut bytes)
        .map_err(|_| "Incomplete Service catalogue input")?;
    String::from_utf8(bytes).map_err(|_| "Service catalogue YAML must be UTF-8")
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request =
        serde_json::from_value(receive(input)?).map_err(|_| "Invalid Service catalogue request")?;
    match request {
        Request::Index { size } => send(output, json!(filenames(&yaml(input, size)?)?)),
        Request::Presets { sizes } => {
            if sizes.len() > MAX_BATCH {
                return Err("Too many Service catalogue files");
            }
            let presets = sizes
                .into_iter()
                .map(|size| catalogue_preset(&yaml(input, size)?))
                .collect::<Result<Vec<_>, &'static str>>()?;
            send(output, json!(presets))
        }
    }
}

pub(crate) fn catalogue_preset(source: &str) -> Result<Value, &'static str> {
    let preset = document(source, false)?;
    portable(&preset)?;
    validation::validate(&preset)?;
    Ok(preset)
}
