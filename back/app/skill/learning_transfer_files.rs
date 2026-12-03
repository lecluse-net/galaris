//! Publish Skill-owned, already rendered migration bytes without overwriting a package.

use std::{
    fs::{self, OpenOptions},
    io::{BufRead, ErrorKind, Read, Write},
    path::Path,
};

use galaris_runtime_protocol::{receive, send};
use rustix::{fs::{CWD, RenameFlags, renameat_with}, io::Errno};
use serde::Deserialize;
use serde_json::json;

use crate::{
    dbadmin::{code, ensure_skills_root, fs_error, require_directory, skills_root},
    legacy_learning_markdown::same_unordered_archive,
    ownership_recovery::{package_path, regular_file, sync_directory},
};

pub(super) const MAX_MARKDOWN_BYTES: usize = 2 * 1024 * 1024; // Existing migration postcondition's preview limit.
const CONFLICT: &str = "Conflicting personal skill files; legacy sources preserved";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Publication {
    pub(super) owner: i32,
    pub(super) code: String,
    pub(super) nonce: String,
    pub(super) markdown: String,
}

fn matches(path: &Path, expected: &str, unordered: bool) -> Result<bool, String> {
    let path = path.join("SKILL.md");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(fs_error("inspect historical Skill package bytes", error)),
    };
    if metadata.len() > MAX_MARKDOWN_BYTES as u64 || metadata.len() != expected.len() as u64 {
        return Ok(false);
    }
    let stream = regular_file(&path)?;
    let mut existing = Vec::with_capacity(metadata.len() as usize);
    stream.take((MAX_MARKDOWN_BYTES + 1) as u64).read_to_end(&mut existing)
        .map_err(|error| fs_error("read historical Skill package bytes", error))?;
    Ok(existing.as_slice() == expected.as_bytes()
        || unordered && existing.len() <= MAX_MARKDOWN_BYTES
        && std::str::from_utf8(&existing).is_ok_and(|value| same_unordered_archive(expected, value)))
}

pub(super) fn prove(root: &Path, owner: i32, code: &str, body: &str, unordered: bool) -> Result<bool, String> {
    let target = package_path(root, Some(owner), code)?;
    Ok(require_directory(&target)? && matches(&target, body, unordered)?)
}

/// Read-only preflight for a package that has not yet been registered.
pub(super) fn prove_new_publication(
    root: &Path, owner: i32, code: &str, body: &str, unordered: bool,
) -> Result<bool, String> {
    let target = package_path(root, Some(owner), code)?;
    Ok(!require_directory(&target)? || matches(&target, body, unordered)?)
}

pub(super) fn publish(root: &Path, request: &Publication) -> Result<&'static str, String> {
    publish_verified(root, request, false)
}

pub(super) fn publish_verified(root: &Path, request: &Publication, unordered: bool) -> Result<&'static str, String> {
    let body = request.markdown.as_bytes();
    if request.owner <= 0 || code(&request.code) != Some(request.code.as_str())
        || request.nonce.len() != 32 || !request.nonce.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        || body.is_empty() || body.len() > MAX_MARKDOWN_BYTES
    {
        return Err("Invalid prepared personal Skill package".into());
    }
    let root = ensure_skills_root(root)?;
    let target = package_path(&root, Some(request.owner), &request.code)?;
    let parent = target.parent().ok_or("Invalid personal Skill package location")?;
    if require_directory(&target)? {
        return if matches(&target, &request.markdown, unordered)? {
            Ok("already_same")
        } else { Err(CONFLICT.into()) };
    }
    fs::create_dir_all(parent).map_err(|error| fs_error("create personal Skill package parent", error))?;

    let staging = root.join(".staging");
    let stage = staging.join(format!("legacy-learning-{}", request.nonce));
    fs::create_dir(&stage).map_err(|error| fs_error("create isolated Skill migration staging", error))?;
    let mut moved = false;
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(stage.join("SKILL.md"))
            .map_err(|error| fs_error("create staged personal Skill Markdown", error))?;
        file.write_all(body).and_then(|_| file.sync_all())
            .map_err(|error| fs_error("write staged personal Skill Markdown", error))?;
        sync_directory(&stage)?;
        match renameat_with(CWD, &stage, CWD, &target, RenameFlags::NOREPLACE) {
            Ok(()) => {
                moved = true;
                sync_directory(parent)?;
                sync_directory(&staging)?;
                Ok("published")
            }
            Err(Errno::EXIST | Errno::NOTEMPTY) if require_directory(&target)?
                && matches(&target, &request.markdown, unordered)? => {
                Ok("already_same")
            }
            Err(Errno::EXIST | Errno::NOTEMPTY) => Err(CONFLICT.into()),
            Err(error) => Err(format!("publish personal Skill without replacing existing bytes: {error}")),
        }
    })();
    let cleanup = if moved {
        Ok(())
    } else {
        fs::remove_dir_all(&stage).map_err(|error| fs_error("clean isolated Skill migration staging", error))
            .and_then(|_| sync_directory(&staging))
    };
    match (result, cleanup) {
        (Ok(state), Ok(())) => Ok(state),
        (Err(primary), Err(cleanup)) => Err(format!("{primary}\n{cleanup}")),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
    }
}

/// Internal launcher boundary. Markdown syntax and exact legacy rendering
/// belong to the preparing Skill migration. This command never interprets it.
pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let value = receive(input).map_err(str::to_owned)?;
    let request: Publication = serde_json::from_value(value)
        .map_err(|_| "Invalid prepared personal Skill package frame")?;
    let state = publish(&skills_root()?, &request)?;
    send(output, json!({"state": state})).map_err(str::to_owned)
}
