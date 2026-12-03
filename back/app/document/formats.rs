//! Effective format catalogue and binary codec registration owned by Documents.
//!
//! The composition root supplies signed contributions. Documents owns the
//! registration rules and selects the codec for the exact document identity.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

pub trait BinaryCodec: Send + Sync {
    fn extract(&self, source: &[u8]) -> Result<String, &'static str>;
}

impl<F> BinaryCodec for F
where
    F: Fn(&[u8]) -> Result<String, &'static str> + Send + Sync,
{
    fn extract(&self, source: &[u8]) -> Result<String, &'static str> {
        self(source)
    }
}

pub struct BinaryFormat {
    pub code: String,
    pub provider: String,
    pub version: u32,
    pub media_type: String,
    pub import_extension: String,
    pub archive_digest: String,
    pub label_en: String,
    pub label_fr: String,
    pub editor: Vec<u8>,
    pub starter: Vec<u8>,
    pub codec: Box<dyn BinaryCodec>,
}

fn valid_code(value: &str) -> bool {
    value.len() <= 80
        && value.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && value.split(['.', '_', '-']).all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase())
        })
        && !matches!(
            value,
            "text" | "data" | "mindmap" | "html" | "form" | "dataset" | "process"
        )
}

pub fn validate_plugin_activation(
    codes: &[String],
    occupied: &[String],
) -> Result<(), &'static str> {
    let mut existing = occupied.iter().map(String::as_str).collect::<BTreeSet<_>>();
    if codes.is_empty()
        || !codes
            .iter()
            .all(|code| valid_code(code) && existing.insert(code))
    {
        return Err("unavailable or duplicate Document format");
    }
    Ok(())
}

#[derive(Default)]
pub struct Registry {
    formats: BTreeMap<String, BinaryFormat>,
}

impl Registry {
    pub(crate) fn available(&self) -> impl Iterator<Item = &str> {
        self.formats.keys().map(String::as_str)
    }

    /// Codes used when looking up existing Documents, including the built-in
    /// types and the effective signed formats in this snapshot.
    pub fn reference_codes(&self) -> impl Iterator<Item = &str> {
        ["text", "data", "mindmap"].into_iter().chain(self.available())
    }

    pub(crate) fn summary_codec(
        &self, code: &str, version: u32, media_type: &str,
    ) -> Option<&dyn BinaryCodec> {
        // The Document provider code describes its byte store. The format
        // publisher is already selected by the effective signed registry.
        self.formats.get(code)
            .filter(|format| format.version == version && format.media_type == media_type)
            .map(|format| format.codec.as_ref())
    }

    pub fn from_supported_releases(releases: Vec<Vec<BinaryFormat>>) -> Self {
        let mut supported = Vec::new();
        let mut owners = BTreeMap::new();
        for release in releases {
            let mut keys = BTreeSet::new();
            if !release.iter().all(|format| {
                valid_code(&format.code)
                    && keys.insert(format.code.as_str())
                    && format.version > 0
                    && !format.provider.is_empty()
                    && format.media_type.contains('/')
                    && format.codec.extract(&format.starter).is_ok()
            }) {
                continue;
            }
            for format in &release {
                *owners.entry(format.code.clone()).or_insert(0_u32) += 1;
            }
            supported.push(release);
        }
        let formats = supported
            .into_iter()
            .filter(|release| {
                release
                    .iter()
                    .all(|format| owners.get(&format.code) == Some(&1))
            })
            .flatten()
            .map(|format| (format.code.clone(), format))
            .collect();
        Self { formats }
    }

    /// Only signed contributions. Digest-specific plugin effectiveness must
    /// never be inferred from a built-in descriptor.
    pub fn catalogue(&self) -> Vec<FormatSummary> {
        self.formats
            .values()
            .map(|format| FormatSummary {
                code: format.code.clone(),
                provider: format.provider.clone(),
                version: format.version,
                media_type: format.media_type.clone(),
                storage_kind: "file",
                icon: "description",
                contract_version: 1,
                capability_complete: true,
                qualification: "not_run",
                import_extensions: vec![format.import_extension.clone()],
                capabilities: [
                    ("editor", "native"),
                    ("preview", "fallback"),
                    ("embed", "fallback"),
                    ("thumbnail", "fallback"),
                    ("pdf", "fallback"),
                    ("native_export", "native"),
                    ("import", "native"),
                ]
                .into(),
                plugin_editor: Some(PluginEditor {
                    module_url: format!(
                        "/api/plugins/assets/{}/{}.mjs",
                        format.archive_digest, format.code
                    ),
                    label: [
                        ("en", format.label_en.clone()),
                        ("fr", format.label_fr.clone()),
                    ]
                    .into(),
                }),
            })
            .collect()
    }

    /// Formats whose bundled surfaces or signed editors are available to the
    /// standalone HTTP host. Storage and reference resolution can know other
    /// historical formats without advertising an editor for them here.
    pub fn document_catalogue(&self) -> Vec<FormatSummary> {
        let mut formats = vec![FormatSummary::ordinary_text()];
        formats.extend(self.catalogue());
        formats
    }

    pub fn editor(&self, digest: &str, code: &str) -> Option<&[u8]> {
        self.formats
            .get(code)
            .filter(|format| format.archive_digest == digest)
            .map(|format| format.editor.as_slice())
    }

    pub fn effective_archives(&self) -> impl Iterator<Item = &str> {
        self.formats
            .values()
            .map(|format| format.archive_digest.as_str())
    }

    pub(super) fn take_binary(&mut self, code: &str) -> Option<BinaryFormat> {
        self.formats.remove(code)
    }

    /// Callers must authorize access to the document source before decoding it.
    pub fn extract(
        &self,
        code: &str,
        provider: &str,
        version: u32,
        source: &[u8],
    ) -> Result<String, &'static str> {
        self.formats
            .get(code)
            .filter(|format| format.provider == provider && format.version == version)
            .ok_or("Document format version unavailable")?
            .codec
            .extract(source)
    }
}

#[derive(Serialize)]
pub struct FormatSummary {
    code: String,
    provider: String,
    version: u32,
    media_type: String,
    storage_kind: &'static str,
    icon: &'static str,
    contract_version: u32,
    capabilities: BTreeMap<&'static str, &'static str>,
    capability_complete: bool,
    qualification: &'static str,
    import_extensions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_editor: Option<PluginEditor>,
}

impl FormatSummary {
    fn ordinary_text() -> Self {
        Self {
            code: "text".into(),
            provider: "galaris".into(),
            version: 1,
            media_type: "text/html".into(),
            storage_kind: "text",
            icon: "description",
            contract_version: 1,
            capabilities: [
                ("editor", "native"),
                ("preview", "native"),
                ("embed", "native"),
                ("thumbnail", "unavailable"),
                ("pdf", "unavailable"),
                ("native_export", "unavailable"),
                ("import", "unavailable"),
            ]
            .into(),
            capability_complete: false,
            qualification: "not_run",
            import_extensions: Vec::new(),
            plugin_editor: None,
        }
    }
}

#[derive(Serialize)]
struct PluginEditor {
    module_url: String,
    label: BTreeMap<&'static str, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed(code: &str, digest: &str, valid_starter: bool) -> BinaryFormat {
        BinaryFormat {
            code: code.to_owned(),
            provider: "example.documents".to_owned(),
            version: 3,
            media_type: "application/x-note".to_owned(),
            import_extension: ".note".to_owned(),
            archive_digest: digest.to_owned(),
            label_en: "Example".to_owned(),
            label_fr: "Exemple".to_owned(),
            editor: b"export {};".to_vec(),
            starter: if valid_starter {
                b"NOTE:starter".to_vec()
            } else {
                b"invalid".to_vec()
            },
            codec: Box::new(|source: &[u8]| {
                let source = source.strip_prefix(b"NOTE:").ok_or("invalid source")?;
                String::from_utf8(source.to_vec()).map_err(|_| "invalid source text")
            }),
        }
    }

    #[test]
    fn admits_an_exact_format_and_asset_only_for_a_complete_qualified_release() {
        let valid = signed("example.documents.good", "valid", true);
        let rejected = vec![
            signed("example.documents.first", "bad", true),
            signed("example.documents.second", "bad", false),
        ];
        let registry = Registry::from_supported_releases(vec![vec![valid], rejected]);
        let code = "example.documents.good";
        assert_eq!(registry.catalogue().len(), 1);
        assert_eq!(
            registry.editor("valid", code),
            Some(b"export {};".as_slice())
        );
        assert!(registry.editor("wrong", code).is_none());
        assert!(registry.editor("bad", "example.documents.first").is_none());
        assert_eq!(
            registry
                .extract(code, "example.documents", 3, b"NOTE:edited")
                .unwrap(),
            "edited"
        );
        assert!(
            registry
                .extract(code, "example.documents", 2, b"NOTE:edited")
                .is_err()
        );
        assert!(
            registry
                .extract(code, "another.publisher", 3, b"NOTE:edited")
                .is_err()
        );
        assert!(
            registry
                .extract(code, "example.documents", 3, b"invalid")
                .is_err()
        );
    }
}
