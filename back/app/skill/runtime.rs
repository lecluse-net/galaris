//! Read-only catalogue for an already admitted Agent runtime. This surface
//! supplies text and attachments, never commands or new execution grants.
use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use sqlx::{
    FromRow, PgConnection, Postgres, Transaction,
    postgres::{PgArguments, PgRow},
    query::QueryAs,
};

use super::{
    metadata, personal,
    storage::{Error, Library},
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Skill {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) eager: bool,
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
        let Some(row) = Visibility::shared(agent, documentation_granted)
            .find(tx, None, Some(code), None)
            .await?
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

/// Parameters of eligible.sql. Keep the caller's transaction and resolve
/// current grants in the statement that actually selects each package.
pub(super) struct Visibility {
    agent: i32,
    documentation: bool,
    limits: Option<personal::Thresholds>,
}

impl Visibility {
    pub(super) fn shared(agent: i32, documentation: bool) -> Self {
        Self { agent, documentation, limits: None }
    }

    pub(super) async fn current(
        db: &mut PgConnection,
        agent: i32,
        documentation: bool,
    ) -> Result<Self, sqlx::Error> {
        Ok(Self {
            agent,
            documentation,
            limits: Some(personal::thresholds(db).await?),
        })
    }

    pub(super) fn query<T>(
        &self,
        statement: &'static str,
    ) -> QueryAs<'static, Postgres, T, PgArguments>
    where
        T: for<'r> FromRow<'r, PgRow>,
    {
        sqlx::query_as(statement)
            .bind(self.agent)
            .bind(self.documentation)
            .bind(self.limits.map(|limits| limits.evidence))
            .bind(self.limits.map(|limits| limits.score))
            .bind(self.limits.map_or(0, |limits| limits.max_active))
    }

    pub(super) async fn contains(
        &self, db: &mut PgConnection, id: Option<i32>, code: Option<&str>, owner: Option<i32>,
    ) -> Result<bool, sqlx::Error> {
        Ok(self.find(db, id, code, owner).await?.is_some())
    }

    async fn find(
        &self,
        db: &mut PgConnection,
        id: Option<i32>,
        code: Option<&str>,
        owner: Option<i32>,
    ) -> Result<Option<Current>, sqlx::Error> {
        self.query(concat!(
            include_str!("eligible.sql"),
            " SELECT id,code,owner_agent_id,revision FROM eligible
              WHERE (id=$6 AND ($8::integer IS NULL OR owner_agent_id=$8))
                 OR (code=$7 AND owner_agent_id IS NOT DISTINCT FROM $8)",
        ))
        .bind(id)
        .bind(code.map(str::to_owned))
        .bind(owner)
        .fetch_optional(db)
        .await
    }
}

/// Lab describes assigned shared packages without reading private guidance.
pub(crate) async fn active_shared_codes(
    db: &mut PgConnection,
    agent: i32,
    documentation_granted: bool,
) -> Result<Vec<String>, sqlx::Error> {
    let rows = Visibility::shared(agent, documentation_granted)
        .query::<(String,)>(concat!(
            include_str!("eligible.sql"),
            " SELECT code FROM eligible ORDER BY code",
        ))
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().map(|(code,)| code).collect())
}

/// The MCP permit already holds the catalogue lock. Resolve just the requested
/// package, without inspecting other users' files or every assigned guide.
pub(super) async fn guide(
    db: &mut PgConnection,
    agent: i32,
    documentation: bool,
    id: Option<i32>,
    code: Option<&str>,
    owner: Option<i32>,
) -> Result<Option<String>, sqlx::Error> {
    let visibility = if code.is_some() && owner.is_none() {
        Visibility::shared(agent, documentation)
    } else {
        Visibility::current(db, agent, documentation).await?
    };
    let Some(row) = visibility.find(db, id, code, owner).await? else {
        return Ok(None);
    };
    let library = runtime_library();
    tokio::task::spawn_blocking(move || {
        if !library.inspect(&row.code, row.owner_agent_id).valid {
            return Ok(None);
        }
        read_package(&library, &row.identity(), "SKILL.md")
    })
    .await
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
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
    selected: Option<&Identity>,
) -> Result<Vec<Skill>, sqlx::Error> {
    catalogue_in(db, agent, documentation_granted, runtime_library(), selected).await
}

pub(super) async fn catalogue_in(
    db: &mut PgConnection,
    agent: i32,
    documentation_granted: bool,
    library: Library,
    selected: Option<&Identity>,
) -> Result<Vec<Skill>, sqlx::Error> {
    let rows = Visibility::current(db, agent, documentation_granted)
        .await?
        .query::<Current>(concat!(
            include_str!("eligible.sql"),
            " SELECT id,code,owner_agent_id,revision FROM eligible
              ORDER BY (owner_agent_id IS NOT NULL),
                  CASE WHEN owner_agent_id IS NULL THEN code END,id",
        ))
        .fetch_all(db)
        .await?;
    let selected = selected.cloned();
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
                // Reserve names in the same order as discovery, including
                // collisions with private packages. Only open the target.
                if selected.as_ref().is_some_and(|target| target != &source) {
                    return None;
                }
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
    let visibility = if source.private_owner.is_none() {
        Visibility::shared(agent, documentation_granted)
    } else {
        Visibility::current(db, agent, documentation_granted).await?
    };
    if !visibility
        .find(db, Some(source.package_id), None, source.private_owner)
        .await?
        .is_some_and(|candidate| candidate.identity() == *source)
    {
        return Ok(None);
    }
    let source = source.clone();
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || read_package(&library, &source, &path))
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?
}

fn read_package(
    library: &Library,
    source: &Identity,
    path: &str,
) -> Result<Option<String>, sqlx::Error> {
    match library
        .package(&source.source_code, source.private_owner)
        .and_then(|package| {
            if !path.is_empty() {
                return package.read_text(path).map(|file| file.content);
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
