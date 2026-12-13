use serde::Serialize;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::{
    service,
    storage::{
        self, Library,
        ownership::{Direction, Marker},
    },
};

const MAX_PERSONAL_PACKAGES: usize = 100;

#[derive(Debug)]
pub(super) enum Error {
    Database(sqlx::Error),
    Storage(storage::Error),
    Missing,
    WrongKind,
    Conflict(&'static str),
    Invalid(&'static str),
    Worker,
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<storage::Error> for Error {
    fn from(error: storage::Error) -> Self {
        Self::Storage(error)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Release,
    Assign(i32),
    Transfer(i32),
}

impl Operation {
    fn direction(self) -> Direction {
        match self {
            Self::Release => Direction::Release,
            _ => Direction::Assign,
        }
    }

    fn target(self) -> Option<i32> {
        match self {
            Self::Release => None,
            Self::Assign(id) | Self::Transfer(id) => Some(id),
        }
    }
}

pub(super) struct Request {
    pub id: Uuid,
    pub skill: i32,
    pub actor: i32,
    pub actor_agent: Option<i32>,
    pub global: bool,
    pub expected_revision: i32,
    pub new_code: Option<String>,
    pub operation: Operation,
}

#[derive(Serialize)]
pub(super) struct Result {
    operation_id: Uuid,
    skill_id: i32,
    code: String,
    uri: String,
    revision: i32,
    pub cleanup_pending: bool,
}

type Outcome<T> = std::result::Result<T, Error>;

#[derive(FromRow)]
struct Receipt {
    skill_id: i32,
    actor_user_id: Option<i32>,
    actor_agent_id: Option<i32>,
    owner_agent_id: i32,
    direction: String,
    source_code: String,
    target_code: String,
    requested_code: Option<String>,
    expected_revision: i32,
    result_revision: i32,
}

impl Receipt {
    fn result(self, operation_id: Uuid) -> Result {
        Result {
            operation_id,
            skill_id: self.skill_id,
            uri: if self.direction == "release" {
                format!("galaris://skill/{}/", self.target_code)
            } else {
                format!(
                    "galaris://skill/personnal/{}/{}/",
                    self.owner_agent_id, self.target_code
                )
            },
            code: self.target_code,
            revision: self.result_revision,
            cleanup_pending: false,
        }
    }

    fn matches_request(&self, request: &Request) -> bool {
        self.skill_id == request.skill
            && self.actor_user_id == request.actor_agent.is_none().then_some(request.actor)
            && self.actor_agent_id == request.actor_agent
            && self.direction == request.operation.direction().as_str()
            && self.expected_revision == request.expected_revision
            && self.requested_code == request.new_code
            && request
                .operation
                .target()
                .is_none_or(|owner| owner == self.owner_agent_id)
    }

    fn matches_marker(&self, marker: &Marker) -> bool {
        self.skill_id == marker.skill_id
            && self.owner_agent_id == marker.owner
            && self.source_code == marker.code
            && self.target_code == marker.target_code
            && self.direction == marker.direction.as_str()
    }
}

#[derive(FromRow)]
struct Package {
    code: String,
    owner_agent_id: Option<i32>,
    system: bool,
    revision: i32,
    deleted: bool,
}

async fn receipt(db: &mut PgConnection, id: Uuid) -> Outcome<Option<Receipt>> {
    Ok(sqlx::query_as(
        "SELECT skill_id,actor_user_id,actor_agent_id,owner_agent_id,direction,
           source_code,target_code,requested_code,expected_revision,result_revision
           FROM public.skill_ownership_releases WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?)
}

async fn package(db: &mut PgConnection, id: i32, locked: bool) -> Outcome<Package> {
    let suite = if locked { " FOR UPDATE" } else { "" };
    sqlx::query_as(&format!(
        "SELECT code,owner_agent_id,system,revision,deleted_at IS NOT NULL AS deleted
           FROM public.skills WHERE id=$1{suite}"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or(Error::Missing)
}

async fn owners(
    db: &mut PgConnection,
    first: Option<i32>,
    second: Option<i32>,
) -> Outcome<Vec<(i32, Option<i32>, bool)>> {
    let ids: Vec<_> = first.into_iter().chain(second).collect();
    Ok(sqlx::query_as(
        "SELECT id,user_id,deleted_at IS NULL FROM public.agents
            WHERE id=ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .fetch_all(db)
    .await?)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> std::result::Result<T, storage::Error> + Send + 'static,
) -> Outcome<T> {
    Ok(tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Error::Worker)??)
}

/// Called only with the catalogue lock. A receipt must match both the journal
/// and the current package identity before any bytes can be removed.
pub(super) async fn recover_pending(
    db: &mut PgConnection,
    library: &Library,
    only: Option<Uuid>,
) -> Outcome<()> {
    let root = library.clone();
    let markers = blocking(move || root.pending_ownership()).await?;
    for marker in markers
        .into_iter()
        .filter(|marker| only.is_none_or(|id| id == marker.operation))
    {
        owners(db, marker.original_owner(), marker.destination_owner()).await?;
        let record = package(db, marker.skill_id, true)
            .await
            .map_err(|error| match error {
                Error::Missing => Error::Conflict(
                    "Le transfert n’a pas de compétence correspondante; originaux conservés",
                ),
                other => other,
            })?;
        let receipt = receipt(db, marker.operation).await?;
        if receipt
            .as_ref()
            .is_some_and(|receipt| !receipt.matches_marker(&marker))
        {
            return Err(Error::Conflict(
                "Le reçu et l’état du transfert divergent; originaux conservés",
            ));
        }
        let committed = receipt.is_some();
        let (owner, code) = if committed {
            (marker.destination_owner(), &marker.target_code)
        } else {
            (marker.original_owner(), &marker.code)
        };
        if record.owner_agent_id != owner || record.code != *code {
            return Err(Error::Conflict(
                "L’identité a changé depuis le transfert; originaux conservés",
            ));
        }
        let library = library.clone();
        blocking(move || library.finalize_ownership(&marker, committed, record.deleted)).await?;
    }
    Ok(())
}

pub(super) struct Staged {
    pub result: Result,
    pub replay: bool,
}

/// The caller holds the authorization and catalogue locks, then independently
/// finishes a new committed receipt or leaves its durable journal for recovery.
pub(super) async fn stage(
    db: &mut PgConnection,
    library: &Library,
    request: &Request,
) -> Outcome<Staged> {
    let operation = request.operation;
    let direction = operation.direction();
    let target_owner = operation.target();
    let personal = matches!(operation, Operation::Transfer(_));
    let mut record = None;
    if personal {
        let current = package(db, request.skill, false).await?;
        let source = current.owner_agent_id.ok_or(Error::Missing)?;
        if current.deleted {
            return Err(Error::Missing);
        }
        let agents = owners(db, Some(source), target_owner).await?;
        let managed = |id| {
            agents.iter().any(|&(agent, user, active)| {
                agent == id && active && (request.global || user == Some(request.actor))
            })
        };
        if !managed(source) || !managed(target_owner.ok_or(Error::Missing)?) {
            return Err(Error::Missing);
        }
        record = Some(current);
    }
    if let Some(receipt) = receipt(db, request.id).await? {
        if !receipt.matches_request(request) {
            return Err(Error::Conflict(
                "Ownership release operation ID was already used differently",
            ));
        }
        return Ok(Staged {
            result: receipt.result(request.id),
            replay: true,
        });
    }
    recover_pending(db, library, None).await?;
    let current = match record {
        Some(record) => record,
        None => package(db, request.skill, false).await?,
    };
    let agents = owners(db, current.owner_agent_id, target_owner).await?;
    if target_owner.is_some_and(|id| {
        !agents
            .iter()
            .any(|(agent, _, active)| *agent == id && *active)
    }) {
        return Err(Error::Missing);
    }
    let record = package(db, request.skill, true).await?;
    if record.deleted || record.owner_agent_id != current.owner_agent_id {
        return Err(Error::Missing);
    }
    if record.system
        || (!personal && (direction == Direction::Release) != record.owner_agent_id.is_some())
    {
        return Err(Error::WrongKind);
    }
    if personal && target_owner == record.owner_agent_id {
        return Err(Error::Invalid("Choisissez un autre propriétaire"));
    }
    if record.revision != request.expected_revision {
        return Err(Error::Conflict("Skill package revision conflict"));
    }
    let target_code = request.new_code.as_deref().unwrap_or(&record.code);
    if !storage::valid_code(target_code)
        || target_owner.is_none() && (storage::system(target_code) || target_code == "personnal")
    {
        return Err(Error::Invalid("Code de compétence invalide ou réservé"));
    }
    let duplicated: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.skills
           WHERE code=$1 AND owner_agent_id IS NOT DISTINCT FROM $2)",
    )
    .bind(target_code)
    .bind(target_owner)
    .fetch_one(&mut *db)
    .await?;
    if duplicated {
        return Err(Error::Conflict("Une compétence utilise déjà ce code"));
    }
    let siblings: Vec<String> = if let Some(owner) = target_owner {
        sqlx::query_scalar(
            "SELECT code FROM public.skills WHERE owner_agent_id=$1 AND deleted_at IS NULL",
        )
        .bind(owner)
        .fetch_all(&mut *db)
        .await?
    } else {
        Vec::new()
    };
    if siblings.len() >= MAX_PERSONAL_PACKAGES {
        return Err(Error::Invalid("Personal skill package budget exceeded"));
    }
    let owner = target_owner
        .or(record.owner_agent_id)
        .ok_or(Error::WrongKind)?;
    let marker = Marker::new(
        request.id,
        request.skill,
        owner,
        record.code.clone(),
        target_code.to_owned(),
        direction,
        if direction == Direction::Release {
            None
        } else {
            record.owner_agent_id
        },
    );
    let revision: i32 = sqlx::query_scalar("UPDATE public.skills SET owner_agent_id=$2,code=$3,
             category_id=NULL,global_enabled=false,revision=revision+1,updated_by=$4,updated_at=now()
             WHERE id=$1 RETURNING revision")
        .bind(request.skill).bind(target_owner).bind(target_code).bind(request.actor)
        .fetch_one(&mut *db).await?;
    let receipt: Receipt = sqlx::query_as("INSERT INTO public.skill_ownership_releases
             (id,skill_id,actor_user_id,owner_agent_id,direction,source_code,target_code,requested_code,
              expected_revision,result_revision,actor_agent_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
             RETURNING skill_id,actor_user_id,actor_agent_id,owner_agent_id,direction,source_code,
                       target_code,requested_code,expected_revision,result_revision")
        .bind(request.id).bind(request.skill).bind(request.actor_agent.is_none().then_some(request.actor)).bind(owner).bind(direction.as_str())
        .bind(&record.code).bind(target_code).bind(&request.new_code).bind(request.expected_revision)
        .bind(revision).bind(request.actor_agent).fetch_one(&mut *db).await?;
    sqlx::query("DELETE FROM public.agent_skills WHERE skill_id=$1")
        .bind(request.skill)
        .execute(&mut *db)
        .await?;
    if let Some(owner) = target_owner {
        sqlx::query("INSERT INTO public.agent_skills(agent_id,skill_id,active) VALUES($1,$2,true)")
            .bind(owner)
            .bind(request.skill)
            .execute(&mut *db)
            .await?;
    } else {
        service::ensure_shared_assignments(db, request.skill).await?;
    }
    let library = library.clone();
    blocking(move || {
        let files = library
            .package(&marker.code, marker.original_owner())?
            .snapshot()?;
        let used = siblings.iter().try_fold(0_u64, |total, code| {
            let size = match library.package(code, target_owner) {
                Ok(package) => package
                    .list()?
                    .iter()
                    .fold(0_u64, |sum, file| sum.saturating_add(file.size)),
                Err(storage::Error::Missing) => 0,
                Err(error) => return Err(error),
            };
            Ok(total.saturating_add(size))
        })?;
        let budget = storage::MAX_EXPANDED.saturating_sub(used);
        library.prepare_ownership(marker, files, budget)
    })
    .await?;
    Ok(Staged {
        result: receipt.result(request.id),
        replay: false,
    })
}
