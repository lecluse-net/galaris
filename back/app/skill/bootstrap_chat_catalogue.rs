//! Seal the authorized read-only System Skill catalogue for packaged Chat.

use std::{future::Future, pin::Pin};

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_saphyr::{from_str_with_options, options};
use sha2::{Digest, Sha256};

use super::{
    Bundled, MAX_PREVIEW_BYTES, bundled, child_dir, child_file, description, filesystem,
    normalize_text, package, package_files, read_bounded, regular_size, safe_path,
};

const KNOWLEDGE: &str = "galaris-knowledge";
const GUIDE: &str = "SKILL.md";
const RUNTIME: &str = "runtime.yaml";
const MAX_PACKAGES: usize = 8;
const MAX_FILES: usize = 32;
const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LOADING_BYTES: u64 = 4_096;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Witness {
    packages: Vec<Identity>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    code: String,
    id: i32,
    revision: i32,
    sha256: [u8; 32],
}

pub struct Resource {
    path: String,
    text: String,
    size: u64,
}

impl Resource {
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn size(&self) -> u64 {
        self.size
    }
}

pub struct Package {
    identity: Identity,
    description: String,
    eager: bool,
    guide_index: usize,
    resources: Vec<Resource>,
}

impl Package {
    pub fn code(&self) -> &str {
        &self.identity.code
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn eager(&self) -> bool {
        self.eager
    }
    pub fn markdown(&self) -> &str {
        &self.resources[self.guide_index].text
    }
    pub fn resources(&self) -> &[Resource] {
        &self.resources
    }
}

pub struct Catalogue {
    witness: Witness,
    packages: Vec<Package>,
}

impl Catalogue {
    pub fn witness(&self) -> &Witness {
        &self.witness
    }
    pub fn packages(&self) -> &[Package] {
        &self.packages
    }
}

pub enum Admission {
    Empty,
    Catalogue(Catalogue),
    Unsupported,
    Busy,
}

pub enum KnowledgeAccess {
    Allowed,
    Denied,
    Busy,
}

/// The documentation owner checks the live Galaris service function. Neither
/// configured Skill activation nor an eager guide can substitute that grant.
pub type KnowledgeCheck = for<'a, 'db> fn(
    &'a mut Transaction<'db, Postgres>,
    i32,
) -> Pin<
    Box<dyn Future<Output = Result<KnowledgeAccess, Error>> + Send + 'a>,
>;

/// Called under the same authorization and Agent identity as the round.
/// Re-read on each provider or Skill boundary, then compare the witness.
pub async fn admit(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    knowledge: KnowledgeCheck,
) -> Result<Admission, Error> {
    let seed = bundled()?;
    let key = crate::dbadmin::learning_lock().map_err(Error::Protocol)?;
    // The configuration writer takes catalogue -> Agent. Holding the Agent
    // guard already is safe only when this inverse lock never waits.
    if !query_scalar::<_, bool>("SELECT pg_catalog.pg_try_advisory_xact_lock_shared($1)")
        .bind(key)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(Admission::Busy);
    }
    let rows = query(
        "SELECT s.id,s.revision,s.system,s.code,s.owner_agent_id,s.deleted_at IS NULL AS live,
                coalesce(a.active,CASE WHEN category.deleted_at IS NULL THEN c.active END,s.global_enabled)
                    AS live_configured
         FROM public.skills s
         LEFT JOIN public.skill_categories category ON category.id=s.category_id
         LEFT JOIN public.agent_skills a ON a.skill_id=s.id AND a.agent_id=$1
         LEFT JOIN public.agent_skill_categories c ON c.category_id=s.category_id AND c.agent_id=$1
         WHERE (s.owner_agent_id IS NULL AND s.enabled AND (
               coalesce(a.active,c.active,s.global_enabled)
               OR coalesce(a.active,CASE WHEN category.deleted_at IS NULL THEN c.active END,s.global_enabled)
            ))
            OR (s.owner_agent_id=$1 AND a.active IS TRUE)
         ORDER BY s.code,s.id LIMIT $2",
    )
    .bind(agent)
    .bind((MAX_PACKAGES + 1) as i64)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() > MAX_PACKAGES {
        return Ok(Admission::Unsupported);
    }
    let mut identities = Vec::new();
    for row in rows {
        let code: &str = row.try_get("code")?;
        // Never reinterpret writable or historical Skill records as code
        // owned by the distribution, even when their labels match.
        if !seed.skills.iter().any(|entry| entry.code == code)
            || !row.try_get::<bool, _>("system")?
            || !row.try_get::<bool, _>("live")?
            || !row.try_get::<bool, _>("live_configured")?
            || row.try_get::<Option<i32>, _>("owner_agent_id")?.is_some()
        {
            return Ok(Admission::Unsupported);
        }
        identities.push(Identity {
            code: code.to_owned(),
            id: row.try_get("id")?,
            revision: row.try_get("revision")?,
            sha256: [0; 32],
        });
    }
    if identities.iter().any(|entry| entry.code == KNOWLEDGE) {
        match knowledge(tx, agent).await? {
            KnowledgeAccess::Allowed => {}
            KnowledgeAccess::Denied => identities.retain(|entry| entry.code != KNOWLEDGE),
            KnowledgeAccess::Busy => return Ok(Admission::Busy),
        }
    }
    if identities.is_empty() {
        return Ok(Admission::Empty);
    }
    Ok(filesystem(move || {
        let mut budget = MAX_TOTAL_BYTES;
        let mut packages = Vec::new();
        for identity in identities {
            let Some(package) = read_package(seed, identity, &mut budget) else {
                return Admission::Unsupported;
            };
            packages.push(package);
        }
        let witness = Witness {
            packages: packages
                .iter()
                .map(|package| package.identity.clone())
                .collect(),
        };
        Admission::Catalogue(Catalogue { witness, packages })
    })
    .await?)
}

fn package_file(path: &str) -> bool {
    path == RUNTIME || is_markdown(path)
}

fn is_markdown(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

fn read_package(seed: &Bundled, identity: Identity, budget: &mut u64) -> Option<Package> {
    let directory = package(seed, &identity.code, None).ok()?;
    let files = package_files(&directory, false).ok()?;
    if files.len() > MAX_FILES {
        return None;
    }
    let mut bytes = Vec::new();
    for metadata in files {
        if !package_file(&metadata.path)
            || metadata.size > MAX_PREVIEW_BYTES
            || metadata.path == RUNTIME && metadata.size > MAX_LOADING_BYTES
        {
            return None;
        }
        *budget = budget.checked_sub(metadata.size)?;
        let parts = safe_path(&metadata.path).ok()?;
        // The size and digest describe the exact bytes from the verified
        // regular file, not just an earlier directory listing.
        let file = open_file_from(&directory, &parts)?;
        let size = regular_size(&file).ok()?;
        if size != metadata.size {
            return None;
        }
        let raw = read_bounded(file, size, MAX_PREVIEW_BYTES).ok()?;
        bytes.push((metadata.path, raw));
    }
    decode(identity, bytes)
}

fn open_file_from(root: &rustix::fd::OwnedFd, parts: &[&str]) -> Option<rustix::fd::OwnedFd> {
    let (leaf, parents) = parts.split_last()?;
    let mut directory = None;
    for parent in parents {
        directory = Some(child_dir(directory.as_ref().unwrap_or(root), parent).ok()?);
    }
    child_file(directory.as_ref().unwrap_or(root), leaf).ok()
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Loading {
    Eager,
    Deferred,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Runtime {
    loading: Loading,
}

fn decode(mut identity: Identity, files: Vec<(String, Vec<u8>)>) -> Option<Package> {
    let mut hasher = Sha256::new();
    hasher.update(b"galaris-chat-system-skill/v1\0");
    let mut resources = Vec::new();
    let mut eager = false;
    let mut guide = None;
    for (path, raw) in files {
        if !package_file(&path) || raw.contains(&0) {
            return None;
        }
        let size = raw.len() as u64;
        hasher.update((path.len() as u64).to_be_bytes());
        hasher.update(path.as_bytes());
        hasher.update(size.to_be_bytes());
        hasher.update(&raw);
        let text = normalize_text(raw).ok()?;
        if path == RUNTIME {
            let rules = options! { with_snippet: false };
            let runtime: Runtime = from_str_with_options(&text, rules).ok()?;
            eager = matches!(runtime.loading, Loading::Eager);
        } else if path == GUIDE {
            guide = Some((resources.len(), description(&text, &identity.code).ok()?));
        }
        resources.push(Resource { path, text, size });
    }
    let (guide_index, description) = guide?;
    identity.sha256 = hasher.finalize().into();
    Some(Package {
        identity,
        description,
        eager,
        guide_index,
        resources,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn witness() -> Identity {
        Identity {
            code: KNOWLEDGE.to_owned(),
            id: 21,
            revision: 3,
            sha256: [0; 32],
        }
    }

    fn sample(policy: &[u8], reference: &[u8]) -> Vec<(String, Vec<u8>)> {
        vec![
            (
                GUIDE.into(),
                b"---\nname: galaris-knowledge\ndescription: Synthetic Guide\n---\n# Source\n"
                    .to_vec(),
            ),
            ("references/guide.md".into(), reference.to_vec()),
            (RUNTIME.into(), policy.to_vec()),
        ]
    }

    #[test]
    fn seal_the_guide_loading_kind_and_all_readable_resource_bytes() {
        let eager = decode(
            witness(),
            sample(b"loading: eager\n", b"# Exact reference\n"),
        )
        .unwrap();
        let other = decode(
            witness(),
            sample(b"loading: deferred\n", b"# Exact reference\n"),
        )
        .unwrap();
        let changed = decode(
            witness(),
            sample(b"loading: eager\n", b"# Changed reference\n"),
        )
        .unwrap();
        assert!(eager.eager() && !other.eager());
        assert_eq!(eager.description(), "Synthetic Guide");
        assert_eq!(eager.resources()[1].path(), "references/guide.md");
        assert_ne!(eager.identity.sha256, other.identity.sha256);
        assert_ne!(eager.identity.sha256, changed.identity.sha256);
        assert!(decode(witness(), sample(b"loading: script\n", b"text")).is_none());
        let mut script = sample(b"loading: eager\n", b"text");
        script.push(("scripts/custom.sh".into(), b"write something".to_vec()));
        assert!(decode(witness(), script).is_none());
    }
}
