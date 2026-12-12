//! Read-only catalogue for an already admitted Agent runtime. This surface
//! supplies text and attachments, never commands or new execution grants.
use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};

use super::{
    metadata, personal,
    storage::{Error, Library},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Skill {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) eager: bool,
    pub(crate) file_count: usize,
    pub(crate) total_size: u64,
    pub(crate) source: Identity,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    pub(crate) package_id: i32,
    pub(crate) source_code: String,
    pub(crate) private_owner: Option<i32>,
    pub(crate) revision: i32,
}

/// A read barrier for eager instructions. Acquire it before agent or Services
/// locks, the same order used by Agent edits and Skill assignment changes.
pub(crate) struct EagerCatalogue(());

impl EagerCatalogue {
    pub(crate) async fn lock(tx: &mut Transaction<'_, Postgres>) -> Result<Self, sqlx::Error> {
        super::service::read_catalogue(tx).await?;
        Ok(Self(()))
    }

    pub(crate) async fn assigned_guide(
        self,
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        documentation_granted: bool,
        code: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let Some(row) = eligible(tx, agent, documentation_granted)
            .await?
            .into_iter()
            .find(|row| row.code == code && row.owner_agent_id.is_none())
        else {
            return Ok(None);
        };
        // Use the ordinary library and eager policy even for a bundled guide.
        // A private package with the same code must not replace its identity.
        tokio::task::spawn_blocking(move || {
            let library = Library::default();
            if !library.inspect(&row.code, None).valid {
                return None;
            }
            let package = library.package(&row.code, None).ok()?;
            let policy = String::from_utf8(package.read_limit("runtime.yaml", 4096).ok()?).ok()?;
            (metadata::loading(&policy) == metadata::Loading::Eager)
                .then(|| package.read_text("SKILL.md").ok().map(|file| file.content))
                .flatten()
        })
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))
    }
}

#[derive(FromRow)]
struct Current {
    id: i32,
    code: String,
    owner_agent_id: Option<i32>,
    revision: i32,
}

impl Current {
    fn identity(self) -> Identity {
        Identity {
            package_id: self.id,
            source_code: self.code,
            private_owner: self.owner_agent_id,
            revision: self.revision,
        }
    }
}

fn name(code: &str, kind: &str, identity: &str, occupied: &mut BTreeSet<String>) -> String {
    if code.len() <= 40 && occupied.insert(code.to_owned()) {
        return code.to_owned();
    }
    for attempt in 0.. {
        let hash = hex::encode(Sha256::digest(
            format!("{kind}:{identity}:{attempt}").as_bytes(),
        ));
        let candidate = format!("{kind}-{}-{}", &code[..code.len().min(18)], &hash[..12]);
        if occupied.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

pub(super) async fn eligible_ids(
    db: &mut PgConnection,
    agent: i32,
    docs: bool,
) -> Result<Vec<i32>, sqlx::Error> {
    Ok(eligible(db, agent, docs)
        .await?
        .into_iter()
        .map(|r| r.id)
        .collect())
}

async fn eligible(
    db: &mut PgConnection,
    agent: i32,
    documentation_granted: bool,
) -> Result<Vec<Current>, sqlx::Error> {
    let limits = personal::thresholds(db).await?;
    sqlx::query_as("WITH caller AS (
           SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL
         ), learned AS (
           SELECT s.id FROM public.skills s JOIN caller a ON a.id=s.owner_agent_id
           JOIN public.agent_skills sa ON sa.skill_id=s.id AND sa.agent_id=a.id
           WHERE s.deleted_at IS NULL AND s.enabled AND s.learning_key IS NOT NULL AND sa.active
             AND s.learning_evidence_count >= $3 AND s.learning_score >= $4
           ORDER BY s.learning_score DESC,s.id LIMIT $5
         )
         SELECT s.id,s.code,s.owner_agent_id,s.revision FROM public.skills s CROSS JOIN caller a
         LEFT JOIN public.skill_categories c ON c.id=s.category_id AND c.deleted_at IS NULL
         LEFT JOIN public.agent_skill_categories sc ON sc.agent_id=a.id AND sc.category_id=c.id
         LEFT JOIN public.agent_skills sa ON sa.agent_id=a.id AND sa.skill_id=s.id
         WHERE s.deleted_at IS NULL AND s.enabled AND (
           (s.owner_agent_id IS NULL AND COALESCE(sa.active,sc.active,s.global_enabled)
               AND (s.code<>'galaris-knowledge' OR $2)) OR
           (s.owner_agent_id=a.id AND sa.active AND (s.learning_key IS NULL OR s.id IN(SELECT id FROM learned)))
         ) ORDER BY (s.owner_agent_id IS NOT NULL),
              CASE WHEN s.owner_agent_id IS NULL THEN s.code END,s.id")
        .bind(agent).bind(documentation_granted).bind(limits.evidence).bind(limits.score).bind(limits.max_active)
        .fetch_all(db).await
}

#[cfg(test)]
tokio::task_local! {static RUNTIME_LIBRARY: Library;}

#[cfg(test)]
pub(crate) async fn with_fixture<F: Future>(root: std::path::PathBuf, future: F) -> F::Output {
    RUNTIME_LIBRARY
        .scope(Library::synthetic(root), future)
        .await
}

pub(super) fn runtime_library() -> Library {
    #[cfg(test)]
    if let Ok(local) = RUNTIME_LIBRARY.try_with(Clone::clone) {
        return local;
    }
    Library::default()
}

pub(crate) async fn try_read_catalogue(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<bool, sqlx::Error> {
    super::service::try_read_catalogue(tx).await
}

/// A checked caller supplies the live Galaris documentation grant. Passing
/// false keeps the documentation skill hidden, even if its generic grant is on.
pub(crate) async fn catalogue(
    db: &mut PgConnection,
    agent: i32,
    documentation_granted: bool,
) -> Result<Vec<Skill>, sqlx::Error> {
    catalogue_in(db, agent, documentation_granted, runtime_library()).await
}

pub(super) async fn catalogue_in(
    db: &mut PgConnection,
    agent: i32,
    documentation_granted: bool,
    library: Library,
) -> Result<Vec<Skill>, sqlx::Error> {
    let rows = eligible(db, agent, documentation_granted).await?;
    tokio::task::spawn_blocking(move || {
        let mut occupied = BTreeSet::new();
        rows.into_iter()
            .filter_map(|row| {
                let source = row.identity();
                let code = source.source_code.as_str();
                if !super::storage::valid_code(code) {
                    return None;
                }
                let runtime_name = if source.private_owner.is_some() {
                    name(
                        code,
                        "personal",
                        &source.package_id.to_string(),
                        &mut occupied,
                    )
                } else {
                    name(code, "generic", code, &mut occupied)
                };
                let inspection = library.inspect(code, source.private_owner);
                if !inspection.valid {
                    return None;
                }
                let description = inspection.description?;
                let eager = library
                    .package(code, source.private_owner)
                    .ok()
                    .and_then(|package| package.read_limit("runtime.yaml", 4096).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .is_some_and(|policy| metadata::loading(&policy) == metadata::Loading::Eager);
                Some(Skill {
                    name: runtime_name,
                    description,
                    eager,
                    file_count: inspection.file_count,
                    total_size: inspection.total_size,
                    source,
                })
            })
            .collect()
    })
    .await
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

/// Exact identity, authorization and revision are verified on each use. A
/// cached selector is not a warrant to read newly private or revoked material.
pub(crate) async fn read_text(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    documentation_granted: bool,
    source: &Identity,
    path: &str,
) -> Result<Option<String>, sqlx::Error> {
    read_text_in(
        tx,
        agent,
        documentation_granted,
        source,
        path,
        runtime_library(),
    )
    .await
}

pub(super) async fn read_text_in(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    documentation_granted: bool,
    source: &Identity,
    path: &str,
    library: Library,
) -> Result<Option<String>, sqlx::Error> {
    let db = &mut **tx;
    super::service::read_catalogue(db).await?;
    if !eligible(db, agent, documentation_granted)
        .await?
        .into_iter()
        .any(|candidate| candidate.identity() == *source)
    {
        return Ok(None);
    }
    let source = source.clone();
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        match library
            .package(&source.source_code, source.private_owner)
            .and_then(|package| {
                if !path.is_empty() {
                    return package.read_text(&path).map(|file| file.content);
                }
                Ok(package
                    .list()?
                    .into_iter()
                    .map(|file| {
                        format!(
                            "- {} ({} bytes, {})",
                            file.path,
                            file.size,
                            if file.text { "text" } else { "binary" }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }) {
            Ok(content) => Ok(Some(content)),
            Err(Error::Missing | Error::Invalid(_)) => Ok(None),
            Err(error) => Err(sqlx::Error::Protocol(format!(
                "Skill content unavailable: {error:?}"
            ))),
        }
    })
    .await
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_names_are_bounded_stable_and_separate_homonyms() {
        let mut occupied = BTreeSet::new();
        assert_eq!(name("notes", "generic", "notes", &mut occupied), "notes");
        let renamed = name("notes", "personal", "1", &mut occupied);
        let mut same = BTreeSet::from(["notes".to_owned()]);
        assert_eq!(renamed, name("notes", "personal", "1", &mut same));
        assert_ne!(renamed, name("notes", "personal", "2", &mut occupied));
        assert!(name(&"a".repeat(100), "generic", "long", &mut occupied).len() <= 40);
    }
}
