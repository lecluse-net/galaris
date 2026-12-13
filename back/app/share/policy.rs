//! Shared grant commands. The resource owner authorizes access and owns the transaction.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Agent,
    User,
    Team,
}

pub(crate) type Principal = (Kind, i32);

#[derive(Clone, Serialize)]
pub(crate) struct Collaborator {
    pub(crate) kind: Kind,
    pub(crate) id: i32,
    pub(crate) label: String,
    pub(crate) group_ids: Vec<i32>,
    pub(crate) avatar_url: Option<String>,
    pub(crate) has_avatar: bool,
    pub(crate) can_write: bool,
}

impl Collaborator {
    fn principal(&self) -> Principal {
        (self.kind, self.id)
    }

    fn unavailable((kind, id): Principal) -> Self {
        Self {
            kind,
            id,
            label: format!("#{id}"),
            group_ids: vec![],
            avatar_url: None,
            has_avatar: false,
            can_write: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Level {
    Private,
    Groups,
    Public,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Grant {
    pub(crate) kind: Kind,
    pub(crate) id: i32,
    #[serde(default)]
    pub(crate) can_write: bool,
}

#[derive(Deserialize)]
pub(crate) struct Update {
    pub(crate) level: Level,
    #[serde(default)]
    pub(crate) can_write: bool,
    pub(crate) grants: Vec<Grant>,
    pub(crate) expected_lock_version: i32,
}

#[derive(Deserialize)]
pub(crate) struct SingleGrantUpdate {
    pub(crate) kind: Kind,
    pub(crate) id: i32,
    // Explicit null removes a grant. Omitting the field is not a removal.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub(crate) can_write: Option<bool>,
    pub(crate) expected_lock_version: i32,
}

#[derive(Serialize)]
pub(crate) struct State {
    lock_version: i32,
    can_manage: bool,
    pub(crate) grants: Vec<Collaborator>,
    options: Vec<Collaborator>,
    pub(crate) level: Level,
    pub(crate) can_write: bool,
    owner: Option<Collaborator>,
    pub(crate) owner_groups: Vec<Collaborator>,
}

impl State {
    /// Project a new private resource without creating a share record.
    pub(crate) fn preview(directory: &[Collaborator], owner: Principal) -> Self {
        Self::from_directory(directory, Some(owner), true, 1)
    }

    fn from_directory(
        directory: &[Collaborator],
        owner: Option<Principal>,
        can_manage: bool,
        lock_version: i32,
    ) -> Self {
        let owner_record = directory
            .iter()
            .find(|p| Some(p.principal()) == owner)
            .cloned();
        let owner_groups = directory
            .iter()
            .filter(|p| {
                p.kind == Kind::Team
                    && owner_record
                        .as_ref()
                        .is_some_and(|o| o.group_ids.contains(&p.id))
            })
            .cloned()
            .collect();
        Self {
            lock_version,
            can_manage,
            grants: Vec::new(),
            options: if can_manage {
                directory
                    .iter()
                    .filter(|p| owner != Some(p.principal()))
                    .cloned()
                    .collect()
            } else {
                vec![]
            },
            level: Level::Private,
            can_write: false,
            owner: owner_record,
            owner_groups,
        }
    }

    pub(crate) fn offers_recipient(&self, principal: Principal) -> bool {
        self.options
            .iter()
            .any(|option| option.principal() == principal)
    }
}

#[derive(Debug)]
pub(crate) enum UpdateError {
    NotManager,
    Conflict,
    UnknownRecipient,
    Invalid(&'static str),
    Database(sqlx::Error),
}

impl From<sqlx::Error> for UpdateError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(FromRow)]
pub(crate) struct Policy {
    id: Uuid,
    global_access: i32,
    group_access: i32,
    revision: i32,
    grants: sqlx::types::Json<Vec<Grant>>,
}

impl Policy {
    pub(crate) async fn read(
        db: &mut PgConnection,
        share_id: Uuid,
        resource_kind: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        Ok(Self::read_many(db, &[share_id], resource_kind)
            .await?
            .remove(&share_id))
    }

    pub(crate) async fn read_many(
        db: &mut PgConnection,
        share_ids: &[Uuid],
        resource_kind: &str,
    ) -> Result<BTreeMap<Uuid, Self>, sqlx::Error> {
        let policies = sqlx::query_as::<_, Self>(
            "SELECT c.id, c.global_access, c.group_access, c.revision,
               COALESCE((SELECT jsonb_agg(jsonb_build_object(
                   'kind', CASE WHEN g.agent_id IS NOT NULL THEN 'agent'
                                WHEN g.user_id IS NOT NULL THEN 'user' ELSE 'team' END,
                   'id', COALESCE(g.agent_id,g.user_id,g.team_id),
                   'can_write', g.can_write) ORDER BY g.id)
                 FROM public.share_grants g WHERE g.share_id=c.id), '[]'::jsonb) AS grants
             FROM public.share_configs c
             WHERE c.id=ANY($1) AND c.resource_kind=$2 AND c.deleted_at IS NULL",
        )
        .bind(share_ids)
        .bind(resource_kind)
        .fetch_all(db)
        .await?;
        Ok(policies.into_iter().map(|p| (p.id, p)).collect())
    }

    pub(crate) fn state(
        &self,
        directory: &[Collaborator],
        owner: Option<Principal>,
        can_manage: bool,
        lock_version: i32,
    ) -> State {
        let directory_by_id: BTreeMap<_, _> =
            directory.iter().map(|p| (p.principal(), p)).collect();
        let state = State::from_directory(directory, owner, can_manage, lock_version);
        let mut grants: Vec<Collaborator> = self
            .grants
            .0
            .iter()
            .filter_map(|grant| {
                let key = (grant.kind, grant.id);
                if owner == Some(key) {
                    return None;
                }
                let mut collaborator = directory_by_id
                    .get(&key)
                    .copied()
                    .cloned()
                    .unwrap_or_else(|| Collaborator::unavailable(key));
                collaborator.can_write = grant.can_write;
                Some(collaborator)
            })
            .collect();
        if self.group_access != 0 {
            for group in &state.owner_groups {
                if let Some(grant) = grants
                    .iter_mut()
                    .find(|p| p.principal() == group.principal())
                {
                    grant.can_write |= self.group_access == 2;
                } else {
                    let mut group = group.clone();
                    group.can_write = self.group_access == 2;
                    grants.push(group);
                }
            }
        }
        let level = if self.global_access != 0 {
            Level::Public
        } else if grants.iter().any(|grant| grant.kind == Kind::Team) {
            Level::Groups
        } else {
            Level::Private
        };
        State {
            grants,
            level,
            can_write: self.global_access == 2,
            ..state
        }
    }

    /// Amend just one explicit grant without rewriting inherited groups.
    pub(crate) async fn set_agent(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        current: &State,
        target: i32,
        access: Option<bool>,
    ) -> Result<(), UpdateError> {
        if !current.can_manage {
            return Err(UpdateError::NotManager);
        }
        if !current.offers_recipient((Kind::Agent, target)) {
            return Err(UpdateError::UnknownRecipient);
        }
        if sqlx::query("UPDATE public.share_configs SET revision=revision+1 WHERE id=$1 AND revision=$2 AND deleted_at IS NULL")
            .bind(self.id).bind(self.revision).execute(&mut **tx).await?.rows_affected()!=1{return Err(UpdateError::Conflict)}
        if let Some(write) = access {
            sqlx::query("INSERT INTO public.share_grants(id,share_id,agent_id,can_write) VALUES(gen_random_uuid(),$1,$2,$3)
               ON CONFLICT(share_id,agent_id) DO UPDATE SET can_write=EXCLUDED.can_write")
              .bind(self.id).bind(target).bind(write).execute(&mut **tx).await?;
        } else {
            sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND agent_id=$2")
                .bind(self.id)
                .bind(target)
                .execute(&mut **tx)
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn replace(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        current: &State,
        update: &Update,
    ) -> Result<(), UpdateError> {
        update.validate(current)?;
        let global = if update.level == Level::Public {
            if update.can_write { 2 } else { 1 }
        } else {
            0
        };
        // Change the revision before touching grants. A caller racing a different
        // owner command cannot write based on a superseded projection.
        let result = sqlx::query(
            "UPDATE public.share_configs
             SET global_access=$2, group_access=0, revision=revision+1
             WHERE id=$1 AND revision=$3 AND deleted_at IS NULL",
        )
        .bind(self.id)
        .bind(global)
        .bind(self.revision)
        .execute(&mut **tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(UpdateError::Conflict);
        }
        sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
            .bind(self.id)
            .execute(&mut **tx)
            .await?;
        let insert = sqlx::query(
            "INSERT INTO public.share_grants(id,share_id,agent_id,user_id,team_id,can_write)
             SELECT gen_random_uuid(), $1, CASE WHEN kind='agent' THEN id END,
                    CASE WHEN kind='user' THEN id END, CASE WHEN kind='team' THEN id END, can_write
             FROM jsonb_to_recordset($2::jsonb) AS g(kind text,id integer,can_write boolean)",
        )
        .bind(self.id)
        .bind(sqlx::types::Json(&update.grants))
        .execute(&mut **tx)
        .await;
        match insert {
            Ok(_) => Ok(()),
            Err(error)
                if error
                    .as_database_error()
                    .is_some_and(|error| error.is_foreign_key_violation()) =>
            {
                Err(UpdateError::UnknownRecipient)
            }
            Err(error) => Err(error.into()),
        }
    }
}

impl Update {
    pub(crate) fn validate(&self, current: &State) -> Result<(), UpdateError> {
        if self.expected_lock_version < 1 || self.grants.iter().any(|p| p.id < 1) {
            return Err(UpdateError::Invalid("Invalid sharing request"));
        }
        if !current.can_manage {
            return Err(UpdateError::NotManager);
        }
        if self.expected_lock_version != current.lock_version {
            return Err(UpdateError::Conflict);
        }
        let recipients: BTreeSet<_> = self.grants.iter().map(|p| (p.kind, p.id)).collect();
        if recipients.len() != self.grants.len() {
            return Err(UpdateError::Invalid("Duplicate collaborators"));
        }
        let has_groups = recipients.iter().any(|(kind, _)| *kind == Kind::Team);
        if self.level == Level::Groups && !has_groups {
            return Err(UpdateError::Invalid("Select at least one group"));
        }
        if self.level == Level::Private && has_groups {
            return Err(UpdateError::Invalid(
                "Group sharing requires the groups level",
            ));
        }
        let available: BTreeSet<_> = current
            .options
            .iter()
            .chain(&current.grants)
            .map(Collaborator::principal)
            .collect();
        if !recipients.is_subset(&available) {
            return Err(UpdateError::UnknownRecipient);
        }
        Ok(())
    }
}
