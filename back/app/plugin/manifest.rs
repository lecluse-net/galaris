//! Versioned signed plugin manifests and their expected archive members.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::VerificationError::{self, InvalidBundle};

type Result<T> = std::result::Result<T, VerificationError>;

const MAX_WASM_BYTES: u32 = 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    format_version: u32,
    code: String,
    version: String,
    label: LocalizedText,
    description: LocalizedText,
    minimum_galaris_version: String,
    maximum_galaris_version_exclusive: String,
    contributions: Vec<Contribution>,
    #[serde(default)]
    python_requirements: Vec<String>,
    #[serde(default)]
    runtime_requirements: Vec<RuntimeRequirement>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LocalizedText {
    en: String,
    fr: String,
}

impl LocalizedText {
    fn valid(&self) -> bool {
        [&self.en, &self.fr]
            .into_iter()
            .all(|text| (1..=2000).contains(&text.trim().chars().take(2001).count()))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeRequirement {
    code: String,
    image: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    code: String,
    label: LocalizedText,
    contract_version: u32,
    sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "family", rename_all = "snake_case", deny_unknown_fields)]
enum Contribution {
    ServicePreset(Asset),
    DataTemplate(Asset),
    LlmProvider(Asset),
    FileShareProtocol(Asset),
    DocumentFormat {
        code: String,
        label: LocalizedText,
        contract_version: u32,
        sha256: String,
        version: u32,
        frontend_sha256: String,
        wasm: Option<WasmDocument>,
        initial_sha256: Option<String>,
    },
    PreviewConverter {
        code: String,
        label: LocalizedText,
        contract_version: u32,
        sha256: String,
        wasm: Option<WasmPreview>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WasmDocument {
    media_type: String,
    source_extension: String,
    max_input_bytes: u32,
    max_text_bytes: u32,
}

impl WasmDocument {
    fn valid(&self) -> bool {
        let media_type = self.media_type.trim().strip_prefix("application/");
        let suffix = media_type.and_then(|value| {
            value
                .strip_prefix("vnd.")
                .or_else(|| value.strip_prefix("x-"))
        });
        suffix.is_some_and(|value| value.len() <= 101 && lower_token(value, b".+-"))
            && source_extension(&self.source_extension)
            && wasm_bounds(self.max_input_bytes, self.max_text_bytes)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WasmPreview {
    source_extension: String,
    max_input_bytes: u32,
    max_output_bytes: u32,
}

pub(super) enum WasmContribution<'a> {
    Document {
        code: &'a str,
        label_en: &'a str,
        label_fr: &'a str,
        version: u32,
        media_type: &'a str,
        source_extension: &'a str,
        max_input_bytes: usize,
        max_text_bytes: usize,
    },
    Preview {
        code: &'a str,
        source_extension: &'a str,
        max_input_bytes: usize,
        max_output_bytes: usize,
    },
}

impl WasmPreview {
    fn valid(&self) -> bool {
        source_extension(&self.source_extension)
            && wasm_bounds(self.max_input_bytes, self.max_output_bytes)
    }
}

fn wasm_bounds(input: u32, output: u32) -> bool {
    (1..=MAX_WASM_BYTES).contains(&input) && (1..=MAX_WASM_BYTES).contains(&output)
}

fn source_extension(value: &str) -> bool {
    value
        .trim()
        .strip_prefix('.')
        .is_some_and(|extension| extension.len() <= 31 && lower_token(extension, b"-"))
}

fn lower_token(input: &str, extra: &[u8]) -> bool {
    let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    input.bytes().next().is_some_and(alphanumeric)
        && input
            .bytes()
            .all(|byte| alphanumeric(byte) || extra.contains(&byte))
}

fn simple_code(code: &str) -> bool {
    code.as_bytes().first().is_some_and(u8::is_ascii_lowercase) && lower_token(code, b"-")
}

pub(super) fn namespaced_code(code: &str) -> bool {
    code.len() <= 100 && code.contains('.') && code.split('.').all(simple_code)
}

pub(super) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub(super) fn version(value: &str) -> Option<[u32; 3]> {
    let mut parts = value.trim().split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next()?;
        if part.len() > 9
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        *number = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

fn exact_python_requirement(input: &str) -> bool {
    fn token(value: &str, extra: &[u8]) -> bool {
        value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || extra.contains(&byte))
    }
    let input = input.trim();
    input.len() <= 128
        && input
            .split_once("==")
            .is_some_and(|(package, pinned)| token(package, b"_.-") && token(pinned, b"_.+!-"))
}

fn pinned_image(input: &str) -> bool {
    let input = input.trim();
    input.len() <= 255
        && input
            .split_once("@sha256:")
            .is_some_and(|(image, fingerprint)| lower_token(image, b".:/_-") && digest(fingerprint))
}

impl Contribution {
    fn fields(&self) -> (&str, &LocalizedText, u32, &str) {
        let (code, label, contract, digest) = match self {
            Self::ServicePreset(asset)
            | Self::LlmProvider(asset)
            | Self::FileShareProtocol(asset)
            | Self::DataTemplate(asset) => (
                &asset.code,
                &asset.label,
                asset.contract_version,
                &asset.sha256,
            ),
            Self::PreviewConverter {
                code,
                label,
                contract_version,
                sha256,
                ..
            }
            | Self::DocumentFormat {
                code,
                label,
                contract_version,
                sha256,
                ..
            } => (code, label, *contract_version, sha256),
        };
        (code.trim(), label, contract, digest.trim())
    }

    fn executable(&self) -> bool {
        !matches!(self, Self::ServicePreset(_) | Self::DataTemplate(_))
    }

    fn members<'a>(
        &'a self,
        format: u32,
        plugin: &str,
        files: &mut BTreeMap<String, &'a str>,
    ) -> Result<()> {
        let (code, label, contract, fingerprint) = self.fields();
        if !label.valid() {
            return Err(InvalidBundle);
        }
        let in_namespace = code == plugin
            || code
                .strip_prefix(plugin)
                .is_some_and(|suffix| suffix.starts_with('.'));
        if matches!(self, Self::ServicePreset(_)) {
            if code.len() > 100 || !simple_code(code) {
                return Err(InvalidBundle);
            }
        } else if format == 1 || !namespaced_code(code) || !in_namespace {
            return Err(InvalidBundle);
        }
        if contract
            != if self.executable() && format == 3 {
                2
            } else {
                1
            }
        {
            return Err(InvalidBundle);
        }

        let backend = if format == 3 { "json" } else { "py" };
        let path = match self {
            Self::ServicePreset(_) => format!("services/{code}.yaml"),
            Self::DataTemplate(_) => format!("data/{code}.json"),
            Self::LlmProvider(_) | Self::FileShareProtocol(_) => {
                format!("backend/{code}.{backend}")
            }
            Self::PreviewConverter { wasm, .. } => match (format, wasm) {
                (3, Some(settings)) if settings.valid() => format!("backend/{code}.wasm"),
                (2, None) => format!("backend/{code}.py"),
                _ => return Err(InvalidBundle),
            },
            Self::DocumentFormat {
                version,
                frontend_sha256,
                wasm,
                initial_sha256,
                ..
            } => {
                if !(1..=99999).contains(version) {
                    return Err(InvalidBundle);
                }
                insert_member(
                    files,
                    format!("frontend/{code}.mjs"),
                    frontend_sha256.trim(),
                )?;
                match (wasm, initial_sha256) {
                    (Some(settings), Some(initial)) if format == 3 && settings.valid() => {
                        insert_member(files, format!("backend/{code}.bin"), initial.trim())?;
                        format!("backend/{code}.wasm")
                    }
                    (None, None) => format!("backend/{code}.{backend}"),
                    _ => return Err(InvalidBundle),
                }
            }
        };
        insert_member(files, path, fingerprint)
    }
}

fn insert_member<'a>(
    files: &mut BTreeMap<String, &'a str>,
    path: String,
    fingerprint: &'a str,
) -> Result<()> {
    if !digest(fingerprint) || files.insert(path, fingerprint).is_some() {
        return Err(InvalidBundle);
    }
    Ok(())
}

impl Manifest {
    pub(super) fn document_codes(&self) -> impl Iterator<Item = &str> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::DocumentFormat { code, .. } => Some(code.trim()),
            _ => None,
        })
    }

    pub(super) fn contains_only_wasm_documents(&self) -> bool {
        self.format_version == 3 && !self.contributions.is_empty()
            && self.contributions.iter().all(|item| matches!(
                item, Contribution::DocumentFormat { wasm: Some(_), .. }
            ))
    }

    pub(super) fn contains_only_v3_documents(&self) -> bool {
        self.format_version == 3 && !self.contributions.is_empty()
            && self.contributions.iter().all(|item| matches!(item, Contribution::DocumentFormat { .. }))
    }

    pub(super) fn declarative_document_versions(&self) -> impl Iterator<Item = (&str, u32)> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::DocumentFormat { code, version, wasm: None, .. } if self.format_version == 3 => {
                Some((code.trim(), *version))
            }
            _ => None,
        })
    }

    /// Preview converters may publish Data models and declarative Service
    /// presets under the same signed activation receipt. A preset in this
    /// family requires a Data model too. No other family is admitted here.
    pub(super) fn is_wasm_preview_family(&self) -> bool {
        self.format_version == 3
            && self.contributions.iter().any(|item| {
                matches!(item, Contribution::PreviewConverter { wasm: Some(_), .. })
            })
            && self.contributions.iter().all(|item| {
                matches!(item, Contribution::PreviewConverter { wasm: Some(_), .. }
                    | Contribution::DataTemplate(_) | Contribution::ServicePreset(_))
            })
            && (self.preset_codes().next().is_none() || self.template_codes().next().is_some())
    }

    pub(super) fn is_mixed_wasm_preview_family(&self) -> bool {
        self.is_wasm_preview_family() && self.preset_codes().next().is_some()
    }

    pub(super) fn preview_codes(&self) -> impl Iterator<Item = &str> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::PreviewConverter { code, .. } => Some(code.trim()),
            _ => None,
        })
    }

    pub(super) fn host_supported(&self, host: &str) -> bool {
        let Some(host) = version(host) else { return false; };
        let bounds = version(&self.minimum_galaris_version)
            .zip(version(&self.maximum_galaris_version_exclusive));
        bounds.is_some_and(|(minimum, maximum)| minimum <= host && host < maximum)
    }

    pub(super) fn contains_only_service_presets(&self) -> bool {
        !self.contributions.is_empty()
            && self.contributions.iter().all(|item| matches!(item, Contribution::ServicePreset(_)))
    }

    pub(super) fn contains_only_data_templates(&self) -> bool {
        matches!(self.format_version, 2 | 3)
            && !self.contributions.is_empty()
            && self.contributions.iter().all(|item| matches!(item, Contribution::DataTemplate(_)))
    }

    pub(super) fn template_codes(&self) -> impl Iterator<Item = &str> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::DataTemplate(asset) => Some(asset.code.trim()),
            _ => None,
        })
    }

    pub(super) fn contains_only_native_providers(&self) -> bool {
        self.format_version == 3
            && !self.contributions.is_empty()
            && self.contributions.iter().all(|item| matches!(item, Contribution::LlmProvider(_)))
    }

    pub(super) fn provider_labels(&self) -> impl Iterator<Item = (&str, &str)> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::LlmProvider(asset) if self.format_version == 3 => {
                Some((asset.code.trim(), asset.label.en.trim()))
            }
            _ => None,
        })
    }

    /// The current HTTP file adapter accepts its own signed definitions and
    /// matching Service presets, but no unrelated executable contribution.
    pub(super) fn contains_http_file_protocols(&self) -> bool {
        self.format_version == 3
            && self.file_protocol_codes().next().is_some()
            && self.contributions.iter().all(|item| matches!(
                item, Contribution::FileShareProtocol(_) | Contribution::ServicePreset(_)
            ))
    }

    pub(super) fn file_protocol_codes(&self) -> impl Iterator<Item = &str> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::FileShareProtocol(asset) => Some(asset.code.trim()),
            _ => None,
        })
    }

    pub(super) fn wasm_contributions(&self) -> impl Iterator<Item = WasmContribution<'_>> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::DocumentFormat { code, label, version, wasm: Some(settings), .. } => {
                Some(WasmContribution::Document {
                    code: code.trim(),
                    label_en: label.en.trim(),
                    label_fr: label.fr.trim(),
                    version: *version,
                    media_type: settings.media_type.trim(),
                    source_extension: settings.source_extension.trim(),
                    max_input_bytes: settings.max_input_bytes as usize,
                    max_text_bytes: settings.max_text_bytes as usize,
                })
            }
            Contribution::PreviewConverter { code, wasm: Some(settings), .. } => {
                Some(WasmContribution::Preview {
                    code: code.trim(), source_extension: settings.source_extension.trim(),
                    max_input_bytes: settings.max_input_bytes as usize,
                    max_output_bytes: settings.max_output_bytes as usize,
                })
            }
            _ => None,
        })
    }

    pub(super) fn preset_codes(&self) -> impl Iterator<Item = &str> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::ServicePreset(asset) => Some(asset.code.trim()),
            _ => None,
        })
    }

    pub(super) fn executable(&self) -> bool {
        self.contributions.iter().any(Contribution::executable)
    }

    pub(super) fn legacy_executable(&self) -> bool {
        self.format_version == 2 && self.executable()
    }

    pub(super) fn identity(&self) -> (&str, &str) {
        (self.code.trim(), self.version.trim())
    }

    pub(super) fn declared_files(&self) -> Result<BTreeMap<String, &str>> {
        let (plugin, release_version) = self.identity();
        let minimum = version(&self.minimum_galaris_version).ok_or(InvalidBundle)?;
        let maximum = version(&self.maximum_galaris_version_exclusive).ok_or(InvalidBundle)?;
        if !matches!(self.format_version, 1..=3)
            || !namespaced_code(plugin)
            || version(release_version).is_none()
            || minimum >= maximum
            || !self.label.valid()
            || !self.description.valid()
            || !(1..=16).contains(&self.contributions.len())
        {
            return Err(InvalidBundle);
        }
        self.validate_dependencies()?;
        let mut files = BTreeMap::new();
        let mut codes = HashSet::new();
        for item in &self.contributions {
            if !codes.insert(item.fields().0) {
                return Err(InvalidBundle);
            }
            item.members(self.format_version, plugin, &mut files)?;
        }
        Ok(files)
    }

    fn validate_dependencies(&self) -> Result<()> {
        let has_dependencies =
            !self.python_requirements.is_empty() || !self.runtime_requirements.is_empty();
        if has_dependencies && (self.format_version != 2 || !self.executable()) {
            return Err(InvalidBundle);
        }
        if self.python_requirements.len() > 20
            || self.runtime_requirements.len() > 8
            || !self
                .python_requirements
                .iter()
                .all(|package| exact_python_requirement(package))
        {
            return Err(InvalidBundle);
        }
        let mut codes = HashSet::new();
        if !self.runtime_requirements.iter().all(|runtime| {
            let code = runtime.code.trim();
            namespaced_code(code) && pinned_image(&runtime.image) && codes.insert(code)
        }) {
            return Err(InvalidBundle);
        }
        Ok(())
    }
}

pub(super) fn canonical_manifest(value: &Manifest) -> std::result::Result<Value, &'static str> {
    fn trim(value: &mut Value) {
        match value {
            Value::String(text) if text.len() != text.trim().len() => {
                *text = text.trim().to_owned()
            }
            Value::Array(values) => values.iter_mut().for_each(trim),
            Value::Object(fields) => fields.values_mut().for_each(trim),
            _ => {}
        }
    }
    let mut value = serde_json::to_value(value).map_err(|_| "Could not compare release manifests")?;
    trim(&mut value);
    Ok(value)
}
