//! Agent profiles, titles and teams within an authorized management scope.
use super::{Deserialize, DirectoryError, Map, Postgres, Transaction, Value, json};
use crate::core::authorize;

const INVALID: DirectoryError =
    DirectoryError::InvalidRequest("Invalid agent administration arguments.");
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Read {
    Options,
    Memberships,
    Groups,
    Titles,
}

pub(crate) struct Scope {
    caller: i32,
    manager: i32,
    global_manager: bool,
    global_delegation: bool,
}

impl Scope {
    pub(crate) fn scope(&self) -> (i32, bool, bool) {
        (self.manager, self.global_manager, self.global_delegation)
    }

    pub(crate) async fn authorize(
        tx: &mut Tx<'_>,
        caller: i32,
        global_delegation: bool,
        extra: &[&str],
    ) -> Result<Self, DirectoryError> {
        let manager = crate::app::agent::lock_manager(tx, caller)
            .await
            .map_err(|_| DirectoryError::Storage)?
            .ok_or(DirectoryError::Forbidden)?;
        let mut codes = vec!["AGENT_EDIT", "AGENT_MANAGE_ALL"];
        codes.extend_from_slice(extra);
        let grants = authorize::lock_granted_codes_in(tx, manager, None, &codes)
            .await
            .map_err(|_| DirectoryError::Storage)?;
        if !grants.contains("AGENT_EDIT") || !extra.iter().all(|&code| grants.contains(code)) {
            return Err(DirectoryError::Forbidden);
        }
        let global_manager = grants.contains("AGENT_MANAGE_ALL");
        Ok(Self { caller, manager, global_manager, global_delegation })
    }

    pub(crate) async fn target(&self, tx: &mut Tx<'_>, id: i32) -> Result<(), DirectoryError> {
        self.target_status(tx, id, false).await
    }
    async fn target_status(
        &self,
        tx: &mut Tx<'_>,
        id: i32,
        archived: bool,
    ) -> Result<(), DirectoryError> {
        if id == self.caller {
            return Err(DirectoryError::Forbidden);
        }
        sqlx::query_scalar::<_, i32>(
            "SELECT id FROM public.agents WHERE id=$1
            AND (deleted_at IS NULL OR ($4 AND deleted_by=$2)) AND (user_id=$2 OR $3) FOR SHARE",
        )
        .bind(id)
        .bind(self.manager)
        .bind(self.global_manager)
        .bind(archived)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| DirectoryError::Storage)?
        .ok_or(DirectoryError::Forbidden)?;
        if !self.global_delegation {
            lock_shared_team(tx, self.caller, id).await?;
        }
        Ok(())
    }

    pub(crate) async fn read(
        &self,
        tx: &mut Tx<'_>,
        query: Read,
        args: Map<String, Value>,
    ) -> Result<Value, DirectoryError> {
        if query == Read::Options {
            return self.options(tx, args).await;
        }
        let memberships = query == Read::Memberships;
        if args.contains_key("agent_id") != memberships {
            return Err(INVALID);
        }
        let Args {
            agent_id,
            skip,
            limit,
        } = serde_json::from_value(Value::Object(args)).map_err(|_| INVALID)?;
        if skip < 0 || limit < 1 {
            return Err(INVALID);
        }
        if memberships {
            self.target(tx, agent_id.ok_or(INVALID)?).await?;
        }
        let (items, total): (Value, i64) = if query == Read::Titles {
            let titles: Vec<Value> = sqlx::query_scalar(
                "SELECT jsonb_build_object('id',id,'agent_id',null,'label',label,'gender',gender)
                FROM public.titles ORDER BY id OFFSET $1 LIMIT $2 FOR SHARE",
            )
            .bind(skip)
            .bind(limit)
            .fetch_all(&mut **tx)
            .await
            .map_err(|_| DirectoryError::Storage)?;
            (Value::Array(titles), 0)
        } else {
            sqlx::query_as(r#"SELECT coalesce(jsonb_agg(page.item ORDER BY page."order",page.name,page.id),'[]'::jsonb),
                (SELECT count(*) FROM public.agent_groups WHERE deleted_at IS NULL)
                FROM (SELECT team.id, team.name, team."order",
                    jsonb_build_object('id',team.id,'name',team.name,'order',team."order",'agent_id',$1::integer)
                    || CASE WHEN $1 IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('present',EXISTS(
                        SELECT FROM public.agent_teams member WHERE member.agent_id=$1 AND member.team_id=team.id
                    )) END AS item
                    FROM public.agent_groups team WHERE team.deleted_at IS NULL
                    ORDER BY team."order",team.name,team.id OFFSET $2 LIMIT $3 FOR SHARE OF team
                ) page"#)
                .bind(agent_id).bind(skip).bind(limit).fetch_one(&mut **tx).await.map_err(|_|DirectoryError::Storage)?
        };
        let mut page = json!({"agent_id":agent_id,"items":items,"skip":skip,"limit":limit});
        if memberships {
            page["total"] = json!(total);
        }
        Ok(page)
    }
}

pub(crate) async fn has_all(tx: &mut Tx<'_>, manager: i32, codes: &[&str]) -> Result<bool, DirectoryError> {
    let grants = authorize::lock_granted_codes_in(tx, manager, None, codes)
        .await
        .map_err(|_| DirectoryError::Storage)?;
    Ok(codes.iter().all(|&code| grants.contains(code)))
}

fn default_limit() -> i64 {
    50
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    agent_id: Option<i32>,
    #[serde(default)]
    skip: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}

mod options;
mod portrait;
mod profile_edit;
mod references;
pub(crate) use references::{Change, reference_target};

pub(crate) async fn lock_shared_team(
    tx: &mut Tx<'_>,
    caller: i32,
    id: i32,
) -> Result<(), DirectoryError> {
    lock_shared_teams(tx, caller, &[id]).await
}

/// Pin one live common team per peer without loading the team's whole roster.
/// The caller has already checked management of each target agent.
pub(crate) async fn lock_shared_teams(
    tx: &mut Tx<'_>,
    caller: i32,
    ids: &[i32],
) -> Result<(), DirectoryError> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let granted = sqlx::query_scalar::<_, i32>(
        "SELECT target.id FROM unnest($2::integer[]) target(id)
         JOIN LATERAL (
            SELECT team_id FROM public.agent_team_peers
            WHERE agent_id=$1 AND peer_id=target.id ORDER BY team_id LIMIT 1 FOR SHARE
         ) shared ON true ORDER BY target.id",
    )
    .bind(caller)
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| DirectoryError::Storage)?;
    if granted != ids {
        return Err(DirectoryError::Forbidden);
    }
    Ok(())
}
