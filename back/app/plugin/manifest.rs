use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Labels {
    en: String,
    fr: String,
}

impl Labels {
    fn normalize(&mut self) -> bool {
        [&mut self.en, &mut self.fr].into_iter().all(|text| {
            strip(text);
            !text.is_empty() && text.chars().count() <= 2_000
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    code: String,
    label: Labels,
    contract_version: u32,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DocumentFormat {
    code: String,
    label: Labels,
    contract_version: u32,
    version: u32,
    sha256: String,
    frontend_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "family", rename_all = "snake_case")]
enum Contribution {
    ServicePreset(Asset),
    DocumentFormat(DocumentFormat),
    LlmProvider(Asset),
    PreviewConverter(Asset),
    DataTemplate(Asset),
    FileShareProtocol(Asset),
}

impl Contribution {
    fn code(&self) -> &str {
        match self {
            Self::DocumentFormat(asset) => &asset.code,
            Self::ServicePreset(asset)
            | Self::LlmProvider(asset)
            | Self::PreviewConverter(asset)
            | Self::DataTemplate(asset)
            | Self::FileShareProtocol(asset) => &asset.code,
        }
    }

    fn is_executable(&self) -> bool {
        !matches!(self, Self::ServicePreset(_) | Self::DataTemplate(_))
    }

    fn normalize(&mut self, plugin: &str) -> bool {
        let is_preset = matches!(self, Self::ServicePreset(_));
        let (code, label, contract_version, sha256) = match self {
            Self::DocumentFormat(format) => {
                if format.code.len() > 80 {
                    return false;
                }
                strip(&mut format.frontend_sha256);
                if !(1..=99_999).contains(&format.version) || !digest(&format.frontend_sha256) {
                    return false;
                }
                (
                    &mut format.code,
                    &mut format.label,
                    format.contract_version,
                    &mut format.sha256,
                )
            }
            Self::ServicePreset(asset)
            | Self::LlmProvider(asset)
            | Self::PreviewConverter(asset)
            | Self::DataTemplate(asset)
            | Self::FileShareProtocol(asset) => (
                &mut asset.code,
                &mut asset.label,
                asset.contract_version,
                &mut asset.sha256,
            ),
        };
        strip(code);
        strip(sha256);
        contract_version == 1
            && digest(sha256)
            && label.normalize()
            && if is_preset {
                code.len() <= 100 && code_part(code)
            } else {
                plugin_code(code)
                    && (code.as_str() == plugin
                        || code
                            .strip_prefix(plugin)
                            .is_some_and(|suffix| suffix.starts_with('.')))
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    format_version: u32,
    pub(super) code: String,
    label: Labels,
    description: Labels,
    pub(super) version: String,
    minimum_galaris_version: String,
    maximum_galaris_version_exclusive: String,
    contributions: Vec<Contribution>,
}

impl Manifest {
    pub(super) fn normalize(&mut self) -> bool {
        for value in [
            &mut self.code,
            &mut self.version,
            &mut self.minimum_galaris_version,
            &mut self.maximum_galaris_version_exclusive,
        ] {
            strip(value);
        }
        let valid_range = version(&self.minimum_galaris_version)
            .zip(version(&self.maximum_galaris_version_exclusive))
            .is_some_and(|(min, max)| min < max);
        if self.format_version != 1
            || !plugin_code(&self.code)
            || !self.label.normalize()
            || !self.description.normalize()
            || version(&self.version).is_none()
            || !valid_range
            || !(1..=16).contains(&self.contributions.len())
        {
            return false;
        }
        let mut distinct = BTreeSet::new();
        for item in &mut self.contributions {
            if !item.normalize(&self.code) || !distinct.insert(item.code()) {
                return false;
            }
        }
        true
    }

    pub(super) fn host_supported(&self, host: &str) -> bool {
        version(host).is_some_and(|host| {
            version(&self.minimum_galaris_version).is_some_and(|min| min <= host)
                && version(&self.maximum_galaris_version_exclusive).is_some_and(|max| host < max)
        })
    }

    pub(super) fn provider_members(&self) -> impl Iterator<Item = ProviderMember<'_>> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::LlmProvider(asset) => Some(ProviderMember {
                code: &asset.code,
                label: &asset.label.en,
                sha256: &asset.sha256,
            }),
            _ => None,
        })
    }

    pub(super) fn file_protocols(&self) -> Vec<String> {
        self.contributions
            .iter()
            .filter_map(|item| match item {
                Contribution::FileShareProtocol(asset) => {
                    Some(format!("{}.file_share", asset.code))
                }
                _ => None,
            })
            .collect()
    }

    pub(super) fn declarative(&self) -> bool {
        self.contributions.iter().all(|item| !item.is_executable())
    }

    pub(super) fn file_protocol_labels(&self) -> impl Iterator<Item = (&str, &str)> {
        self.contributions.iter().filter_map(|item| match item {
            Contribution::FileShareProtocol(asset) => {
                Some((asset.code.as_str(), asset.label.en.as_str()))
            }
            _ => None,
        })
    }

    pub(super) fn members(&self) -> impl Iterator<Item = Member<'_>> {
        self.contributions.iter().flat_map(move |item| {
            let (primary, frontend) = match item {
                Contribution::DataTemplate(asset) => {
                    (Member::Template(&asset.code, &asset.sha256), None)
                }
                Contribution::DocumentFormat(asset) => (
                    Member::Document(&asset.code, &asset.sha256, asset.version, &asset.label),
                    Some(Member::Frontend(&asset.code, &asset.frontend_sha256)),
                ),
                Contribution::LlmProvider(asset) => (
                    Member::Provider(ProviderMember {
                        code: &asset.code,
                        label: &asset.label.en,
                        sha256: &asset.sha256,
                    }),
                    None,
                ),
                Contribution::PreviewConverter(asset) => {
                    (Member::Preview(&asset.code, &asset.sha256), None)
                }
                Contribution::FileShareProtocol(asset) => {
                    (Member::Files(&asset.code, &asset.sha256), None)
                }
                Contribution::ServicePreset(asset) => {
                    (Member::Preset(&asset.code, &asset.sha256), None)
                }
            };
            std::iter::once(primary).chain(frontend)
        })
    }
}

pub(super) enum Member<'a> {
    Template(&'a str, &'a str),
    Document(&'a str, &'a str, u32, &'a Labels),
    Preview(&'a str, &'a str),
    Files(&'a str, &'a str),
    Frontend(&'a str, &'a str),
    Provider(ProviderMember<'a>),
    Preset(&'a str, &'a str),
}

pub(super) struct ProviderMember<'a> {
    pub(super) code: &'a str,
    pub(super) label: &'a str,
    pub(super) sha256: &'a str,
}

pub(super) fn strip(text: &mut String) {
    let trimmed = text.trim();
    if trimmed.len() != text.len() {
        *text = trimmed.to_owned();
    }
}

fn lower_alphanumeric(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

pub(super) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn code_part(value: &str) -> bool {
    value
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_lowercase())
        && value
            .bytes()
            .all(|byte| lower_alphanumeric(byte) || byte == b'-')
}

pub(super) fn plugin_code(value: &str) -> bool {
    value.len() <= 100 && value.contains('.') && value.split('.').all(code_part)
}

pub(super) fn version(value: &str) -> Option<[u32; 3]> {
    let mut parts = value.split('.');
    let mut parsed = [0; 3];
    for output in &mut parsed {
        let part = parts.next()?;
        if part.len() > 9
            || (part.starts_with('0') && part.len() > 1)
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        *output = part.parse().ok()?;
    }
    parts.next().is_none().then_some(parsed)
}
