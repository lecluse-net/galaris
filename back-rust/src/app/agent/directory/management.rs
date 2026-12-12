//! Reference reads under explicit Agent administration delegation. The Service
//! limits the set of peers, and a manager's own privileges limit it again.
use super::{Deserialize, InferenceError, Map, Postgres, Transaction, Value, json};
use crate::{app::services::native_capabilities::AgentReference, core::authorize};

const INVALID: InferenceError =
    InferenceError::InvalidRequest("Invalid agent administration arguments.");
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct Permit {
    query: AgentReference,
    caller: i32,
    manager: i32,
    global_manager: bool,
    global_delegation: bool,
}

impl Permit {
    pub(crate) fn scope(&self) -> (i32, bool, bool) {
        (self.manager, self.global_manager, self.global_delegation)
    }

    pub(crate) fn schema(&self) -> Value {
        schema(self.query)
    }

    pub(crate) async fn authorize(
        tx: &mut Tx<'_>,
        caller: i32,
        query: AgentReference,
    ) -> Result<(i32, i32, Self), InferenceError> {
        Self::authorize_with_mode(tx, caller, query, false).await
    }
    pub(crate) fn scope_hash(&self) -> Result<[u8; 32], InferenceError> {
        use sha2::{Digest, Sha256};
        Ok(
            Sha256::digest(serde_json::to_vec(&self.scope()).map_err(|_| InferenceError::Storage)?)
                .into(),
        )
    }
    pub(crate) async fn authorize_with_mode(
        tx: &mut Tx<'_>,
        caller: i32,
        query: AgentReference,
        asking: bool,
    ) -> Result<(i32, i32, Self), InferenceError> {
        let (service, connection, global_delegation) = query.account(tx, caller, asking).await?;
        let manager: i32 = sqlx::query_scalar(
            "SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
        )
        .bind(caller)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
        let extra_privilege = match query {
            AgentReference::Account(_) => has(tx, manager, "CONNECTION_EDIT").await?,
            AgentReference::Change(op) if op.account() => {
                asking && has(tx, manager, "CONNECTION_EDIT").await?
            }
            AgentReference::Change(
                crate::app::services::native_capabilities::Reference::TeamSet,
            ) => {
                has(tx, manager, "TEAM_ACCESS").await?
                    && has(tx, manager, "TEAM_MEMBERS_EDIT").await?
            }
            AgentReference::Change(
                crate::app::services::native_capabilities::Reference::AvatarDelete
                | crate::app::services::native_capabilities::Reference::AvatarSet
                | crate::app::services::native_capabilities::Reference::AvatarGenerate
                | crate::app::services::native_capabilities::Reference::ProfileUpdate
                | crate::app::services::native_capabilities::Reference::Archive
                | crate::app::services::native_capabilities::Reference::AgentCreate,
            ) => true,
            AgentReference::Change(op) => {
                global_delegation
                    && has(tx, manager, "AGENT_MANAGE_ALL").await?
                    && (!op.group()
                        || (has(tx, manager, "TEAM_ACCESS").await?
                            && has(tx, manager, "TEAM_EDIT").await?))
            }
            AgentReference::Groups | AgentReference::Memberships => {
                has(tx, manager, "TEAM_ACCESS").await?
            }
            AgentReference::Blockers => has(tx, manager, "WORK_EDIT").await?,
            AgentReference::Options
            | AgentReference::Titles
            | AgentReference::Harness
            | AgentReference::SetHarness
            | AgentReference::ResetHarness => true,
        };
        if !extra_privilege || !has(tx, manager, "AGENT_EDIT").await? {
            return Err(InferenceError::Forbidden);
        }
        let global_manager = has(tx, manager, "AGENT_MANAGE_ALL").await?;
        Ok((
            service,
            connection,
            Self {
                query,
                caller,
                manager,
                global_manager,
                global_delegation,
            },
        ))
    }

    pub(crate) async fn target(&self, tx: &mut Tx<'_>, id: i32) -> Result<(), InferenceError> {
        self.target_status(tx, id, false).await
    }
    async fn target_status(
        &self,
        tx: &mut Tx<'_>,
        id: i32,
        archived: bool,
    ) -> Result<(), InferenceError> {
        if id == self.caller {
            return Err(InferenceError::Forbidden);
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
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
        if !self.global_delegation {
            lock_shared_team(tx, self.caller, id).await?;
        }
        Ok(())
    }

    pub(crate) async fn read(
        &self,
        tx: &mut Tx<'_>,
        args: Map<String, Value>,
        encryption_configured: bool,
    ) -> Result<Value, InferenceError> {
        if let AgentReference::Account(read) = self.query {
            let value = Value::Object(args);
            let id = value["agent_id"]
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or(INVALID)?;
            self.target(tx, id).await?;
            return crate::app::services::agent_connections::read(tx, read, id, value).await;
        }
        if matches!(
            self.query,
            AgentReference::Harness | AgentReference::Blockers
        ) {
            let id = args
                .get("agent_id")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .filter(|_| args.len() == 1)
                .ok_or(INVALID)?;
            self.target(tx, id).await?;
            return if self.query == AgentReference::Harness {
                crate::app::harnesses::get_admin_harness(
                    tx,
                    id,
                    self.manager,
                    self.global_manager,
                    encryption_configured,
                )
                .await
            } else {
                crate::app::harnesses::get_agent_work_blockers(tx, id).await
            };
        }
        if self.query == AgentReference::Options {
            return self.options(tx, args).await;
        }
        let memberships = self.query == AgentReference::Memberships;
        if args.contains_key("agent_id") != memberships {
            return Err(INVALID);
        }
        let Args {
            agent_id,
            skip,
            limit,
        } = serde_json::from_value(Value::Object(args)).map_err(|_| INVALID)?;
        if skip < 0 || !(1..=500).contains(&limit) {
            return Err(INVALID);
        }
        if memberships {
            self.target(tx, agent_id.ok_or(INVALID)?).await?;
        }
        let (items, total): (Value, i64) = if self.query == AgentReference::Titles {
            let titles: Vec<Value> = sqlx::query_scalar(
                "SELECT jsonb_build_object('id',id,'agent_id',null,'label',label,'gender',gender)
                FROM public.titles ORDER BY id OFFSET $1 LIMIT $2 FOR SHARE",
            )
            .bind(skip)
            .bind(limit)
            .fetch_all(&mut **tx)
            .await
            .map_err(|_| InferenceError::Storage)?;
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
                .bind(agent_id).bind(skip).bind(limit).fetch_one(&mut **tx).await.map_err(|_|InferenceError::Storage)?
        };
        let mut page = json!({"agent_id":agent_id,"items":items,"skip":skip,"limit":limit});
        if memberships {
            page["total"] = json!(total);
        }
        Ok(page)
    }
}

async fn has(tx: &mut Tx<'_>, manager: i32, code: &str) -> Result<bool, InferenceError> {
    authorize::lock_any(tx, manager, None, &[code])
        .await
        .map_err(|_| InferenceError::Storage)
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

impl Permit {
    pub(crate) async fn call(
        &self,
        tx: &mut Tx<'_>,
        args: Map<String, Value>,
        encryption: Option<&crate::core::params::crypto::Encryption>,
    ) -> Result<Value, InferenceError> {
        use crate::app::harnesses::{self, DriverChoice};
        let choice = match self.query {
            AgentReference::Change(change) => {
                return self
                    .persist_reference(tx, change, Value::Object(args), encryption)
                    .await;
            }
            AgentReference::SetHarness => DriverChoice::Endpoint(
                args.get("harness_id")
                    .and_then(Value::as_str)
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    .ok_or(INVALID)?,
            ),
            AgentReference::ResetHarness => DriverChoice::Embedded(
                match args.get("driver_code") {
                    None => "internal",
                    Some(value) => value
                        .as_str()
                        .filter(|s| matches!(*s, "internal" | "claude_embedded"))
                        .ok_or(INVALID)?,
                }
                .to_owned(),
            ),
            _ => return self.read(tx, args, encryption.is_some()).await,
        };
        let id = args
            .get("agent_id")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(INVALID)?;
        self.target(tx, id).await?;
        harnesses::change_admin_harness(
            tx,
            id,
            self.manager,
            self.global_manager,
            choice,
            encryption.ok_or(InferenceError::Forbidden)?,
        )
        .await
    }

    pub(crate) async fn verify_change(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        result: &Value,
        encryption_configured: bool,
    ) -> Result<(), InferenceError> {
        self.target(tx, agent).await?;
        let mut current = crate::app::harnesses::get_admin_harness(
            tx,
            agent,
            self.manager,
            self.global_manager,
            encryption_configured,
        )
        .await?;
        current["operation_status"] = json!("completed");
        (current == *result)
            .then_some(())
            .ok_or(InferenceError::Forbidden)
    }
}

pub(crate) fn schema(query: AgentReference) -> Value {
    if let AgentReference::Account(read) = query {
        return crate::app::services::agent_connections::schema(read);
    }
    if let AgentReference::Change(op) = query {
        return references::schema(op);
    }
    if query == AgentReference::SetHarness {
        return json!({"type":"object","additionalProperties":false,"required":["agent_id","harness_id"],
                "properties":{"agent_id":{"type":"integer"},"harness_id":{"type":"string","format":"uuid"}}});
    }
    if query == AgentReference::ResetHarness {
        return json!({"type":"object","additionalProperties":false,"required":["agent_id"],
                "properties":{"agent_id":{"type":"integer"},"driver_code":{"type":"string","enum":["internal","claude_embedded"],"default":"internal"}}});
    }
    if matches!(query, AgentReference::Harness | AgentReference::Blockers) {
        return json!({"type":"object","additionalProperties":false,"required":["agent_id"],
                "properties":{"agent_id":{"type":"integer"}}});
    }
    let mut schema = json!({"type":"object","additionalProperties":false,"properties":{
        "skip":{"type":"integer","minimum":0,"default":0},
        "limit":{"type":"integer","minimum":1,"maximum":500,"default":50}
    }});
    if query == AgentReference::Options {
        schema["properties"]["category"] =
            json!({"type":"string","enum":["managers","profiles","voices","harnesses"]});
        schema["required"] = json!(["category"]);
    }
    if query == AgentReference::Memberships {
        schema["properties"]["agent_id"] = json!({"type":"integer"});
        schema["required"] = json!(["agent_id"]);
    }
    schema
}

mod options;
mod portrait;
mod profile_edit;
mod references;
pub(crate) use references::reference_target;

pub(crate) async fn lock_shared_team(
    tx: &mut Tx<'_>,
    caller: i32,
    id: i32,
) -> Result<(), InferenceError> {
    sqlx::query_scalar::<_, i32>(
        "SELECT team.id FROM public.agent_teams mine
                JOIN public.agent_groups team ON team.id=mine.team_id AND team.deleted_at IS NULL
                JOIN public.agent_teams peer ON peer.team_id=mine.team_id
                WHERE mine.agent_id=$1 AND peer.agent_id=$2 ORDER BY team.id LIMIT 1
                FOR SHARE OF team,mine,peer",
    )
    .bind(caller)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .ok_or(InferenceError::Forbidden)?;
    Ok(())
}
