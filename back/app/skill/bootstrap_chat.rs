//! Bind the one packaged Galaris Skill eligible for a standalone Chat turn.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    MAX_PREVIEW_BYTES, bundled, child_file, description, filesystem, is_text, normalize_text,
    package, package_files, read_bounded, regular_size,
};

const CODE: &str = "galaris";
const FILE: &str = "SKILL.md";

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Witness {
    skill_id: i32,
    revision: i32,
    sha256: [u8; 32],
}

pub struct Package {
    witness: Witness,
    description: String,
    markdown: String,
    size: u64,
}

impl Package {
    pub fn witness(&self) -> &Witness {
        &self.witness
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn markdown(&self) -> &str {
        &self.markdown
    }

    pub fn size(&self) -> u64 {
        self.size
    }
}

pub enum Admission {
    Empty,
    Galaris(Package),
    Unsupported,
    Busy,
}

/// Check only Skill authority for an already locked, authorized Chat Agent.
/// Recheck this on the live transaction before each provider request or
/// resource read, and compare the admitted witness, not just the Skill code.
pub async fn admit(db: &mut PgConnection, agent: i32) -> Result<Admission, Error> {
    let key = crate::dbadmin::learning_lock().map_err(Error::Protocol)?;
    // Skill administration enters catalogue -> Agent. Runtime admission
    // already owns the Agent row, so never wait for the reverse order.
    let locked: bool = query_scalar("SELECT pg_catalog.pg_try_advisory_xact_lock_shared($1)")
        .bind(key)
        .fetch_one(&mut *db)
        .await?;
    if !locked {
        return Ok(Admission::Busy);
    }
    let rows = query(
        "SELECT s.id,s.revision,s.system,s.code,s.owner_agent_id,s.deleted_at IS NULL AS live
         FROM public.skills s
         LEFT JOIN public.agent_skills a ON a.skill_id=s.id AND a.agent_id=$1
         LEFT JOIN public.agent_skill_categories c ON c.category_id=s.category_id AND c.agent_id=$1
         WHERE (s.owner_agent_id IS NULL AND s.enabled AND coalesce(a.active,c.active,s.global_enabled))
            OR (s.owner_agent_id=$1 AND a.active IS TRUE)
         ORDER BY s.id LIMIT 2",
    )
    .bind(agent)
    .fetch_all(db)
    .await?;
    // Keep the prior fail-closed superset for all other Skills, including
    // configured archived rows or learned packages whose eligibility we did
    // not resolve. Do not fall back to an empty catalogue if a package fails.
    let row = match rows.as_slice() {
        [] => return Ok(Admission::Empty),
        [row] => row,
        _ => return Ok(Admission::Unsupported),
    };
    if row.try_get::<&str, _>("code")? != CODE
        || !row.try_get::<bool, _>("system")?
        || !row.try_get::<bool, _>("live")?
        || row.try_get::<Option<i32>, _>("owner_agent_id")?.is_some()
    {
        return Ok(Admission::Unsupported);
    }
    let id = row.try_get::<i32, _>("id")?;
    let revision = row.try_get::<i32, _>("revision")?;
    let bundle = bundled()?;
    // Do not trust a package with this spelling in the writable Skills
    // directory. The compiled system catalogue must own the physical path.
    if !bundle.skills.iter().any(|entry| entry.code == CODE) {
        return Ok(Admission::Unsupported);
    }
    Ok(filesystem(move || read_package(bundle, id, revision))
        .await?
        .map_or(Admission::Unsupported, Admission::Galaris))
}

fn read_package(bundle: &super::Bundled, skill_id: i32, revision: i32) -> Option<Package> {
    let directory = package(bundle, CODE, None).ok()?;
    let files = package_files(&directory, false).ok()?;
    let [metadata] = files.as_slice() else {
        return None;
    };
    if metadata.path != FILE || metadata.size == 0 || metadata.size > MAX_PREVIEW_BYTES {
        return None;
    }
    let file = child_file(&directory, FILE).ok()?;
    let size = regular_size(&file).ok()?;
    if size != metadata.size {
        return None;
    }
    let bytes = read_bounded(file, size, MAX_PREVIEW_BYTES).ok()?;
    decode(skill_id, revision, bytes)
}

fn decode(skill_id: i32, revision: i32, bytes: Vec<u8>) -> Option<Package> {
    if bytes.is_empty()
        || u64::try_from(bytes.len()).ok()? > MAX_PREVIEW_BYTES
        || !is_text(FILE, &bytes[..bytes.len().min(4096)])
        || bytes.contains(&0)
    {
        return None;
    }
    let size = bytes.len() as u64;
    let sha256 = Sha256::digest(&bytes).into();
    let markdown = normalize_text(bytes).ok()?;
    let description = description(&markdown, CODE).ok()?;
    Some(Package {
        witness: Witness {
            skill_id,
            revision,
            sha256,
        },
        description,
        markdown,
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_valid_bounded_system_guide_gets_a_witness() {
        let bytes = b"---\r\nname: galaris\r\ndescription: Synthetic description\r\n---\r\n\r\n# Sample\r\n";
        let package = decode(9, 4, bytes.to_vec()).unwrap();
        assert_eq!(package.description(), "Synthetic description");
        assert_eq!(package.size(), bytes.len() as u64);
        assert!(package.markdown().ends_with("# Sample\n"));
        assert_ne!(
            package.witness(),
            decode(9, 5, bytes.to_vec()).unwrap().witness()
        );
        assert_ne!(
            package.witness(),
            decode(10, 4, bytes.to_vec()).unwrap().witness()
        );
        let modified = package.markdown().as_bytes().to_vec();
        assert_ne!(package.witness(), decode(9, 4, modified).unwrap().witness());
        for malformed in [
            b"---\nname: unrelated\ndescription: Not a package\n---\n".as_slice(),
            b"---\nname: galaris\n---\n",
            b"\0",
            b"",
        ] {
            assert!(decode(9, 4, malformed.to_vec()).is_none());
        }
    }
}
