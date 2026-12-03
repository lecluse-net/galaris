//! Live sharing policy state and replacement. The resource owner authorizes
//! the caller and owns the enclosing transaction and its effects.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, Row, query};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Agent,
    User,
    Team,
}

pub type Principal = (Kind, i32);

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Grant {
    pub kind: Kind,
    pub id: i32,
    #[serde(default)]
    pub can_write: bool,
}

impl Grant {
    pub fn principal(self) -> Principal {
        (self.kind, self.id)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Collaborator {
    pub kind: Kind,
    pub id: i32,
    pub label: String,
    pub group_ids: Vec<i32>,
    pub avatar_url: Option<String>,
    pub has_avatar: bool,
    pub can_write: bool,
}

impl Collaborator {
    pub fn principal(&self) -> Principal {
        (self.kind, self.id)
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Private,
    Groups,
    Public,
}

#[derive(Deserialize)]
pub struct Update {
    pub level: Level,
    #[serde(default)]
    pub can_write: bool,
    pub grants: Vec<Grant>,
    pub expected_lock_version: i32,
}

#[derive(Serialize)]
pub struct State {
    pub lock_version: i32,
    pub can_manage: bool,
    pub grants: Vec<Collaborator>,
    pub options: Vec<Collaborator>,
    pub level: Level,
    pub can_write: bool,
    pub owner: Option<Collaborator>,
    pub owner_groups: Vec<Collaborator>,
}

pub struct Policy {
    id: String,
    pub global: i32,
    pub group: i32,
    pub grants: Vec<Grant>,
}

impl Policy {
    pub async fn read(
        db: &mut PgConnection,
        share: &str,
        kind: &str,
    ) -> Result<Option<Self>, Error> {
        let Some(config) = query(
            "SELECT global_access,group_access FROM public.share_configs
             WHERE id=$1::text::uuid AND resource_kind=$2 AND deleted_at IS NULL",
        )
        .bind(share)
        .bind(kind)
        .fetch_optional(&mut *db)
        .await?
        else {
            return Ok(None);
        };
        let rows = query(
            "SELECT agent_id,user_id,team_id,can_write FROM public.share_grants
             WHERE share_id=$1::text::uuid ORDER BY id",
        )
        .bind(share)
        .fetch_all(db)
        .await?;
        let grants = rows
            .iter()
            .map(|row| {
                let key = match (
                    row.try_get("agent_id")?,
                    row.try_get("user_id")?,
                    row.try_get("team_id")?,
                ) {
                    (Some(id), None, None) => (Kind::Agent, id),
                    (None, Some(id), None) => (Kind::User, id),
                    (None, None, Some(id)) => (Kind::Team, id),
                    _ => return Err(Error::Protocol("Invalid sharing principal".into())),
                };
                Ok(Grant {
                    kind: key.0,
                    id: key.1,
                    can_write: row.try_get("can_write")?,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(Some(Self {
            id: share.to_owned(),
            global: config.try_get("global_access")?,
            group: config.try_get("group_access")?,
            grants,
        }))
    }

    pub fn state(
        &self,
        owner: Option<Principal>,
        lock_version: i32,
        can_manage: bool,
        directory: &[Collaborator],
    ) -> State {
        let lookup: BTreeMap<_, _> = directory
            .iter()
            .map(|entry| (entry.principal(), entry))
            .collect();
        let owner_record = owner.and_then(|key| lookup.get(&key).copied()).cloned();
        let owner_groups: Vec<_> = directory
            .iter()
            .filter(|entry| {
                entry.kind == Kind::Team
                    && owner_record
                        .as_ref()
                        .is_some_and(|o| o.group_ids.contains(&entry.id))
            })
            .cloned()
            .collect();
        let mut grants: Vec<_> = self
            .grants
            .iter()
            .filter_map(|grant| {
                let key = grant.principal();
                if Some(key) == owner {
                    return None;
                }
                let mut entry =
                    lookup
                        .get(&key)
                        .copied()
                        .cloned()
                        .unwrap_or_else(|| Collaborator {
                            kind: grant.kind,
                            id: grant.id,
                            label: format!("#{}", grant.id),
                            group_ids: vec![],
                            avatar_url: None,
                            has_avatar: false,
                            can_write: false,
                        });
                entry.can_write = grant.can_write;
                Some(entry)
            })
            .collect();
        if self.group != 0 {
            for team in &owner_groups {
                if let Some(grant) = grants
                    .iter_mut()
                    .find(|grant| grant.principal() == team.principal())
                {
                    grant.can_write |= self.group == 2;
                } else {
                    let mut entry = team.clone();
                    entry.can_write = self.group == 2;
                    grants.push(entry);
                }
            }
        }
        let level = if self.global != 0 {
            Level::Public
        } else if grants.iter().any(|grant| grant.kind == Kind::Team) {
            Level::Groups
        } else {
            Level::Private
        };
        State {
            lock_version,
            can_manage,
            grants,
            level,
            can_write: self.global == 2,
            owner: owner_record,
            owner_groups,
            options: if can_manage {
                directory
                    .iter()
                    .filter(|p| Some(p.principal()) != owner)
                    .cloned()
                    .collect()
            } else {
                vec![]
            },
        }
    }

    /// Replace the policy with already-authorized direct grants. Locking the
    /// effective policy precedes changing any recipient. The caller projects
    /// domain-specific inheritance before committing.
    pub async fn replace(
        &self,
        db: &mut PgConnection,
        kind: &str,
        global: i32,
        grants: &[Grant],
    ) -> Result<(), Error> {
        let config = query(
            "UPDATE public.share_configs SET global_access=$3,group_access=0,revision=revision+1,
             updated_at=clock_timestamp() WHERE id=$1::text::uuid AND resource_kind=$2 AND deleted_at IS NULL",
        ).bind(&self.id).bind(kind).bind(global).execute(&mut *db).await?;
        if config.rows_affected() != 1 {
            return Err(Error::Protocol("The live sharing policy changed".into()));
        }
        query("DELETE FROM public.share_grants WHERE share_id=$1::text::uuid")
            .bind(&self.id)
            .execute(&mut *db)
            .await?;
        let grants =
            serde_json::to_value(grants).map_err(|error| Error::Protocol(error.to_string()))?;
        query(
            "INSERT INTO public.share_grants (id,share_id,agent_id,user_id,team_id,can_write)
             SELECT gen_random_uuid(),$1::text::uuid,
                    CASE WHEN kind='agent' THEN id END,CASE WHEN kind='user' THEN id END,
                    CASE WHEN kind='team' THEN id END,can_write
             FROM jsonb_to_recordset($2::jsonb) AS g(kind text,id integer,can_write boolean)",
        )
        .bind(&self.id)
        .bind(grants)
        .execute(db)
        .await?;
        Ok(())
    }
}
