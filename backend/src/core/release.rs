//! Offline proof of the tested upgrade, image identities and effective Compose model.
//! Never initialize a database connection or echo Compose input in this command.
use chrono::Utc;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};

mod compose;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const UPGRADE: &str = "UPGRADE_QUALIFICATION.json";
const QUALIFICATION: &str = "QUALIFICATION.json";
type Images = BTreeMap<String, String>;

fn hex_id(id: &str, len: usize) -> bool {
    id.len() == len
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn image(id: &str) -> bool {
    id.strip_prefix("sha256:").is_some_and(|s| hex_id(s, 64))
}

fn images(dir: &Path) -> Result<Images> {
    let mut result = Images::new();
    for line in fs::read_to_string(dir.join("IMAGE_IDS"))?.lines() {
        let mut fields = line.split_whitespace();
        let (Some(digest), Some(tag), None) = (fields.next(), fields.next(), fields.next()) else {
            return Err("Invalid release image identity".into());
        };
        if !image(digest) || result.insert(tag.into(), digest.into()).is_some() {
            return Err("Invalid or duplicate release image identity".into());
        }
        if tag.starts_with("galaris-release-back:") {
            return Err("Legacy release format. Requalify a standalone Rust bundle.".into());
        }
    }
    Ok(result)
}

fn selected<'a>(images: &'a Images, component: &str) -> Result<&'a str> {
    let prefix = format!("galaris-release-{component}:");
    let mut matching = images.iter().filter(|(tag, _)| tag.starts_with(&prefix));
    match (matching.next(), matching.next()) {
        (Some((_, digest)), None) => Ok(digest),
        _ => Err(format!("Expected one immutable image for {component}").into()),
    }
}

fn validate_upgrade(dir: &Path, images: &Images, proof: &Value) -> Result<()> {
    if proof["candidate_rust_image"] != selected(images, "rust-back")? {
        return Err("Upgrade evidence does not match the candidate Rust image".into());
    }
    let reference = fs::read_to_string(dir.join("REFERENCE_IMAGE_ID"))?;
    if !image(reference.trim()) || proof["candidate_image"] != reference.trim() {
        return Err("Upgrade evidence does not match the reference fixture".into());
    }
    if !proof["previous_image"].as_str().is_some_and(image)
        || proof
            .get("previous_rust_image")
            .is_some_and(|id| id != "" && !id.as_str().is_some_and(image))
    {
        return Err("Invalid previous image identity".into());
    }
    if proof["convergence"] != "passed" || proof["restoration"] != "passed" {
        return Err("Upgrade and restoration must both have passed".into());
    }
    provenance(proof)
}

fn provenance(proof: &Value) -> Result<()> {
    if ["tests_commit", "tests_sha256"]
        .iter()
        .any(|key| !proof[*key].as_str().is_some_and(|v| !v.trim().is_empty()))
    {
        return Err("Missing test provenance".into());
    }
    Ok(())
}

fn promote(
    dir: &Path,
    images: &Images,
    proof: &Value,
    hash: &str,
    installed: &str,
    rust: &str,
) -> Result<()> {
    if !hex_id(fs::read_to_string(dir.join("SOURCE_COMMIT"))?.trim(), 40) {
        return Err("A working tree is not a committed release".into());
    }
    let qualification: Value = serde_json::from_slice(&fs::read(dir.join(QUALIFICATION))?)?;
    if qualification["images"] != json!(images)
        || qualification["standalone"] != "rust-only-v1"
        || qualification["upgrade_sha256"] != hash
    {
        return Err("Standalone qualification does not match images or upgrade evidence".into());
    }
    let previous = proof["previous_rust_image"].as_str().unwrap_or_default();
    let pair = proof["previous_image"] == installed && previous == rust;
    let standalone = installed.is_empty()
        && (rust.is_empty() || rust == previous || proof["candidate_rust_image"] == rust);
    if !pair && !standalone {
        return Err("Installed images differ from the qualified upgrade".into());
    }
    Ok(())
}

// Rename only fully written evidence. A failed qualification must never leave
// a partially written marker that a later operation could accept.

fn publish(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let tmp = dir.join(format!(".{name}.{}", uuid::Uuid::new_v4()));
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| -> io::Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&tmp, dir.join(name))
    })();
    if let Err(error) = result {
        if let Err(cleanup) = fs::remove_file(tmp) {
            eprintln!("Evidence cleanup failed: {cleanup}");
        }
        return Err(error.into());
    }
    Ok(())
}

fn publish_json(dir: &Path, name: &str, proof: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(proof)?;
    bytes.push(b'\n');
    publish(dir, name, &bytes)
}

fn record(dir: &Path, images: &Images, proof: Value) -> Result<()> {
    validate_upgrade(dir, images, &proof)?;
    for marker in [QUALIFICATION, "TESTED_IMAGE_IDS"] {
        match fs::remove_file(dir.join(marker)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    publish_json(dir, UPGRADE, &proof)?;
    let mut checksums = String::new();
    for name in [
        "SOURCE_COMMIT",
        "REFERENCE_IMAGE_ID",
        "IMAGE_IDS",
        "compose.release.yaml",
        "images.tar.gz",
        UPGRADE,
    ] {
        let mut digest = Sha256::new();
        io::copy(&mut fs::File::open(dir.join(name))?, &mut digest)?;
        checksums.push_str(&format!("{:x}  {name}\n", digest.finalize()));
    }
    publish(dir, "SHA256SUMS", checksums.as_bytes())
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    let [mode, directory, rest @ ..] = args else {
        return Err(
            "Usage: release (record-upgrade|check-upgrade|qualify|promote) DIRECTORY [OPTIONS]"
                .into(),
        );
    };
    let dir = Path::new(directory);
    let mut options = BTreeMap::new();
    let mut iter = rest.iter().map(String::as_str);
    while let Some(flag) = iter.next() {
        let value = match (mode.as_str(), flag) {
            ("qualify", "--standalone-tested") | ("promote", "--compose-config") => "true",
            ("promote", "--installed" | "--installed-rust")
            | (
                "record-upgrade",
                "--previous" | "--previous-rust" | "--candidate" | "--candidate-rust",
            )
            | ("record-upgrade" | "qualify", "--tests-commit" | "--tests-sha256") => {
                iter.next().ok_or("Missing release option value")?
            }
            _ => return Err("Invalid release option".into()),
        };
        if options.insert(flag, value).is_some() {
            return Err("Duplicate release option".into());
        }
    }
    let get = |key: &str| options.get(key).copied().unwrap_or("");
    let images = images(dir)?;
    if mode == "record-upgrade" {
        return record(
            dir,
            &images,
            json!({
                "version":2,"created_at":Utc::now().to_rfc3339(),
                "previous_image":get("--previous"),"candidate_image":get("--candidate"),
                "previous_rust_image":get("--previous-rust"),"candidate_rust_image":get("--candidate-rust"),
                "tests_commit":get("--tests-commit"),"tests_sha256":get("--tests-sha256"),
                "convergence":"passed","restoration":"passed",
                "dataset":"restore_probe synthetic nonempty fixture; not a production-volume qualification",
                "backup":"quiescent coordinated database/files/keys","external_harnesses":"not exercised"
            }),
        );
    }
    let bytes = fs::read(dir.join(UPGRADE))?;
    let proof: Value = serde_json::from_slice(&bytes)?;
    validate_upgrade(dir, &images, &proof)?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    match mode.as_str() {
        "check-upgrade" => Ok(()),
        "promote" => {
            promote(
                dir,
                &images,
                &proof,
                &hash,
                get("--installed"),
                get("--installed-rust"),
            )?;
            if options.contains_key("--compose-config") {
                let config = serde_json::from_reader(io::stdin().lock())
                    .map_err(|_| "Invalid effective Compose JSON")?;
                compose::validate(&images, &config)?;
            }
            Ok(())
        }
        "qualify" if options.contains_key("--standalone-tested") => {
            let qualification = json!({"version":2,"images":images,"standalone":"rust-only-v1",
                "tests_commit":get("--tests-commit"),"tests_sha256":get("--tests-sha256"),
                "upgrade_sha256":hash,"browser_workflows":"passed","image_checks":"passed"});
            provenance(&qualification)?;
            publish_json(dir, QUALIFICATION, &qualification)
        }
        "qualify" => Err("Standalone Rust qualification is required".into()),
        _ => Err("Unknown release command".into()),
    }
}
