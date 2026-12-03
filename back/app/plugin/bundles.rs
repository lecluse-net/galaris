//! Bounded ZIP verification. Verified members never leave memory as files.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_services::catalog_yaml::parse_plugin_preset;
use serde::Deserialize;
use serde_json::{Value, json};
use zip::{CompressionMethod, ZipArchive, read::ZipReadOptions};

use crate::{
    VerificationError,
    manifest::{Manifest, WasmContribution},
    public_key, sha256, verify,
};
use VerificationError::{ArchiveTooLarge, InvalidBundle, InvalidSignature, UntrustedPublisher};

pub(super) const MAX_UPLOAD_BYTES: usize = 2 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ENTRY_BYTES: u64 = 512 * 1024;
const MAX_ENTRIES: usize = 50;
const MANIFEST: &str = "manifest.json";
const SIGNATURE: &str = "manifest.sig";

type Archive<'a> = ZipArchive<Cursor<&'a [u8]>>;
type Result<T> = std::result::Result<T, VerificationError>;

#[derive(Deserialize)]
pub(super) struct Request {
    archive: String,
    publishers: BTreeMap<String, String>,
}

pub(super) struct VerifiedArchive {
    manifest: Vec<u8>,
    pub(super) parsed: Manifest,
    pub(super) signer: String,
    pub(super) digest: String,
    pub(super) presets: Vec<Value>,
    files: BTreeMap<String, Vec<u8>>,
}

impl VerifiedArchive {
    pub(super) fn member(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    pub(super) fn qualify_wasm(&self) -> std::result::Result<(), &'static str> {
        let member = |path: String| {
            self.files
                .get(&path)
                .ok_or("Missing verified plugin member")
        };
        for item in self.parsed.wasm_contributions() {
            match item {
                WasmContribution::Document {
                    code,
                    max_input_bytes,
                    max_text_bytes,
                    ..
                } => {
                    let module = member(format!("backend/{code}.wasm"))?;
                    let initial = member(format!("backend/{code}.bin"))?;
                    crate::wasm_document::qualify_initial(
                        module,
                        initial,
                        max_input_bytes,
                        max_text_bytes,
                    )?;
                }
                WasmContribution::Preview { code, .. } => {
                    crate::wasm_preview::qualify_module(member(format!("backend/{code}.wasm"))?)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn wire(&self) -> Value {
        let files: BTreeMap<_, _> = self
            .files
            .iter()
            .map(|(name, bytes)| (name, STANDARD.encode(bytes)))
            .collect();
        json!({"manifest":STANDARD.encode(&self.manifest), "signer":self.signer,
            "digest":self.digest, "files":files, "presets":self.presets})
    }
}

fn inventory(archive: &mut Archive<'_>) -> Result<BTreeMap<String, usize>> {
    if archive.len() > MAX_ENTRIES {
        return Err(ArchiveTooLarge);
    }
    if archive.has_duplicate_names()
        || archive
            .has_overlapping_entries()
            .map_err(|_| InvalidBundle)?
    {
        return Err(InvalidBundle);
    }
    let mut files = BTreeMap::new();
    let mut expanded = 0;
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index).map_err(|_| InvalidBundle)?;
        let file_type = (file.external_attributes() >> 16) & 0o170000;
        if file.encrypted()
            || !matches!(file_type, 0 | 0o100000)
            || !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(InvalidBundle);
        }
        if file.size() > MAX_ENTRY_BYTES || file.size() > MAX_EXPANDED_BYTES - expanded {
            return Err(ArchiveTooLarge);
        }
        expanded += file.size();
        let name = std::str::from_utf8(file.name_raw()).map_err(|_| InvalidBundle)?;
        if files.insert(name.to_owned(), index).is_some() {
            return Err(InvalidBundle);
        }
    }
    Ok(files)
}

fn read_member(archive: &mut Archive<'_>, index: usize) -> Result<Vec<u8>> {
    let file = archive
        .by_index_with_options(
            index,
            ZipReadOptions::new().enforce_header_consistency(true),
        )
        .map_err(|_| InvalidBundle)?;
    let size = file.size() as usize;
    let mut data = Vec::with_capacity(size);
    file.take(MAX_ENTRY_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|_| InvalidBundle)?;
    if size != data.len() {
        return Err(InvalidBundle);
    }
    Ok(data)
}

pub(super) fn verify_archive(request: Request) -> Result<VerifiedArchive> {
    if request.archive.len() > (MAX_UPLOAD_BYTES + 2) / 3 * 4 {
        return Err(ArchiveTooLarge);
    }
    let bytes = STANDARD
        .decode(request.archive)
        .map_err(|_| InvalidBundle)?;
    verify_bytes(&bytes, &request.publishers)
}

pub(super) fn verify_bytes(
    bytes: &[u8],
    publishers: &BTreeMap<String, String>,
) -> Result<VerifiedArchive> {
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(ArchiveTooLarge);
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| InvalidBundle)?;
    let mut inventory = inventory(&mut archive)?;
    let manifest = read_member(
        &mut archive,
        inventory.remove(MANIFEST).ok_or(InvalidBundle)?,
    )?;
    let signature = read_member(
        &mut archive,
        inventory.remove(SIGNATURE).ok_or(InvalidBundle)?,
    )?;
    let parsed: Manifest = serde_json::from_slice(&manifest).map_err(|_| InvalidBundle)?;
    let declared = parsed.declared_files()?;
    if !declared.keys().eq(inventory.keys()) {
        return Err(InvalidBundle);
    }
    let (publisher, _) = parsed.identity().0.split_once('.').ok_or(InvalidBundle)?;
    let key = publishers
        .get(publisher)
        .and_then(|value| public_key(value))
        .ok_or(UntrustedPublisher)?;
    verify(&key, &manifest, &signature)?;

    let mut files = BTreeMap::new();
    let mut presets = BTreeMap::new();
    let (plugin, version) = parsed.identity();
    for (path, expected_digest) in declared {
        let content = read_member(&mut archive, inventory[&path])?;
        if content.is_empty() || sha256(&content) != expected_digest {
            return Err(InvalidSignature);
        }
        if path.ends_with(".wasm") {
            if !content.starts_with(b"\0asm") {
                return Err(InvalidBundle);
            }
        } else if let Some(code) = path
            .strip_prefix("services/")
            .and_then(|path| path.strip_suffix(".yaml"))
        {
            let source = std::str::from_utf8(&content).map_err(|_| InvalidBundle)?;
            presets.insert(
                code.to_owned(),
                parse_plugin_preset(source, code, plugin, version).map_err(|_| InvalidBundle)?,
            );
            continue;
        } else if path.starts_with("data/") {
            serde_json::from_slice::<Value>(&content).map_err(|_| InvalidBundle)?;
        } else if !path.ends_with(".bin") {
            std::str::from_utf8(&content).map_err(|_| InvalidBundle)?;
        }
        files.insert(path, content);
    }
    let presets = parsed
        .preset_codes()
        .map(|code| presets.remove(code).ok_or(InvalidBundle))
        .collect::<Result<_>>()?;
    Ok(VerifiedArchive {
        manifest,
        parsed,
        signer: sha256(&key),
        digest: sha256(bytes),
        presets,
        files,
    })
}
