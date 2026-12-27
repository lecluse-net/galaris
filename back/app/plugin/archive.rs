//! Verification of signed plugin contributions without extracting files.

use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};

use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipArchive, read::ZipReadOptions};

use super::{
    manifest::{Manifest, Member},
    provider::ProviderDeclaration,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InvalidArchive {
    TooLarge,
    Invalid,
    Untrusted,
    Signature,
    ProviderDefinition,
}

#[derive(Debug)]
pub(super) struct VerifiedArchive {
    pub manifest: Manifest,
    pub digest: String,
    pub signer: String,
    pub providers: Vec<ProviderDeclaration>,
    pub templates: BTreeMap<String, Vec<u8>>,
    pub frontend: BTreeMap<String, Vec<u8>>,
    pub documents: Vec<super::DocumentFormat>,
    pub previews: BTreeMap<String, String>,
    pub files: BTreeMap<String, Vec<String>>,
    pub presets: Vec<serde_json::Value>,
    pub presets_supported: bool,
}

type Archive<'a> = ZipArchive<Cursor<&'a [u8]>>;

fn member(archive: &mut Archive<'_>, index: usize) -> Result<Vec<u8>, InvalidArchive> {
    let file = archive
        .by_index_with_options(
            index,
            ZipReadOptions::new().enforce_header_consistency(true),
        )
        .map_err(|_| InvalidArchive::Invalid)?;
    // A forged ZIP size is never an allocation request. Read only as far
    // as the signed inventory can describe and check for a trailing byte.
    let expected = usize::try_from(file.size()).map_err(|_| InvalidArchive::TooLarge)?;
    if expected > crate::core::allocation_capacity() {
        return Err(InvalidArchive::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(expected as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| InvalidArchive::Invalid)?;
    if bytes.len() != expected {
        return Err(InvalidArchive::Invalid);
    }
    Ok(bytes)
}

pub(super) fn read(
    bytes: &[u8],
    publishers: &BTreeMap<String, String>,
) -> Result<VerifiedArchive, InvalidArchive> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| InvalidArchive::Invalid)?;
    if archive.has_duplicate_names()
        || archive
            .has_overlapping_entries()
            .map_err(|_| InvalidArchive::Invalid)?
    {
        return Err(InvalidArchive::Invalid);
    }
    let mut inventory = BTreeMap::new();
    for index in 0..archive.len() {
        let file = archive
            .by_index_raw(index)
            .map_err(|_| InvalidArchive::Invalid)?;
        let kind = (file.external_attributes() >> 16) & 0o170000;
        if file.encrypted()
            || !matches!(kind, 0 | 0o100000)
            || !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(InvalidArchive::Invalid);
        }
        let name = std::str::from_utf8(file.name_raw()).map_err(|_| InvalidArchive::Invalid)?;
        if inventory.insert(name.to_owned(), index).is_some() {
            return Err(InvalidArchive::Invalid);
        }
    }
    let mut take = |path: &str| {
        member(
            &mut archive,
            inventory.remove(path).ok_or(InvalidArchive::Invalid)?,
        )
    };
    let manifest_bytes = take("manifest.json")?;
    let signature = take("manifest.sig")?;
    let mut manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).map_err(|_| InvalidArchive::Invalid)?;
    if !manifest.normalize() {
        return Err(InvalidArchive::Invalid);
    }
    let (publisher, _) = manifest
        .code
        .split_once('.')
        .ok_or(InvalidArchive::Invalid)?;
    let key = publishers.get(publisher).ok_or(InvalidArchive::Untrusted)?;
    let mut key_bytes = [0; 32];
    hex::decode_to_slice(key, &mut key_bytes).map_err(|_| InvalidArchive::Untrusted)?;
    let public = VerifyingKey::from_bytes(&key_bytes).map_err(|_| InvalidArchive::Untrusted)?;
    let signature = Signature::from_slice(&signature).map_err(|_| InvalidArchive::Signature)?;
    public
        .verify_strict(&manifest_bytes, &signature)
        .map_err(|_| InvalidArchive::Signature)?;

    let digest = hex::encode(Sha256::digest(bytes));
    let mut providers = Vec::new();
    let mut templates = BTreeMap::new();
    let mut frontend = BTreeMap::new();
    let mut documents = Vec::new();
    let mut previews = BTreeMap::new();
    let mut files = BTreeMap::new();
    let mut presets = Vec::new();
    let mut presets_supported = true;
    for item in manifest.members() {
        let (path, expected) = match &item {
            Member::Template(code, hash) => (format!("data/{code}.json"), *hash),
            Member::Frontend(code, hash) => (format!("frontend/{code}.mjs"), *hash),
            Member::Document(code, hash, ..)
            | Member::Preview(code, hash)
            | Member::Files(code, hash) => (format!("backend/{code}.json"), *hash),
            Member::Provider(asset) => (format!("backend/{}.json", asset.code), asset.sha256),
            Member::Preset(code, hash) => (format!("services/{code}.yaml"), *hash),
        };
        let data = take(&path)?;
        if data.is_empty() || hex::encode(Sha256::digest(&data)) != expected {
            return Err(InvalidArchive::Signature);
        }
        std::str::from_utf8(&data).map_err(|_| InvalidArchive::Invalid)?;
        match item {
            Member::Template(code, _) => {
                serde_json::from_slice::<&serde_json::value::RawValue>(&data)
                    .map_err(|_| InvalidArchive::Invalid)?;
                templates.insert(code.to_owned(), data);
            }
            Member::Frontend(code, _) => {
                frontend.insert(code.to_owned(), data);
            }
            Member::Provider(item) => providers.push(
                ProviderDeclaration::from_member(item.code, item.label, &digest, &data)
                    .ok_or(InvalidArchive::ProviderDefinition)?,
            ),
            Member::Document(code, _, version, label) => {
                let format = super::DocumentFormat::parse(code, version, label, &digest, &data)
                    .ok_or(InvalidArchive::Invalid)?;
                documents.push(format);
            }
            Member::Preview(code, _) => {
                let config: Preview =
                    serde_json::from_slice(&data).map_err(|_| InvalidArchive::Invalid)?;
                if config.converter != "utf8"
                    || !config.extension.starts_with('.')
                    || !safe_name(&config.extension[1..])
                    || previews.contains_key(&config.extension)
                {
                    return Err(InvalidArchive::Invalid);
                }
                previews.insert(config.extension, code.to_owned());
            }
            Member::Files(code, _) => {
                let mut config: Files =
                    serde_json::from_slice(&data).map_err(|_| InvalidArchive::Invalid)?;
                let mut unique = std::collections::BTreeSet::new();
                if config.transport != "http_bearer"
                    || config.names.iter().any(|name| !safe_name(name))
                {
                    return Err(InvalidArchive::Invalid);
                }
                config.names.retain(|name| unique.insert(name.clone()));
                files.insert(code.to_owned(), config.names);
            }
            Member::Preset(code, _) => {
                let (preset, supported) = super::presets::parse(
                    &data,
                    code,
                    &manifest.code,
                    &manifest.version,
                    &manifest.file_protocols(),
                )
                .ok_or(InvalidArchive::Invalid)?;
                presets.push(preset);
                presets_supported &= supported;
            }
        }
    }
    if !inventory.is_empty() {
        return Err(InvalidArchive::Invalid);
    }
    Ok(VerifiedArchive {
        manifest,
        digest,
        signer: hex::encode(Sha256::digest(key_bytes)),
        providers,
        templates,
        frontend,
        documents,
        previews,
        files,
        presets,
        presets_supported,
    })
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    converter: String,
    extension: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Files {
    transport: String,
    names: Vec<String>,
}

fn safe_name(value: &str) -> bool {
    !matches!(value, "" | "." | "..")
        && !value.contains(['/', '\\', '?', '#', '%'])
        && !value.chars().any(char::is_control)
}
