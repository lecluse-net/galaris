//! Reference reads under explicit Agent administration delegation. The Service
//! limits the set of peers, and a manager's own privileges limit it again.
use super::{Deserialize, InferenceError, Map, Postgres, Transaction, Value, json};
use crate::{
    app::services::native_capabilities::{AgentReference, Reference},
    core::{authorize, store},
};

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
        let manager = crate::app::agent::lock_manager(tx, caller)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
        let extra: &[&str] = match query {
            AgentReference::Account(_) => &["CONNECTION_EDIT"],
            AgentReference::Change(op) if op.account() => {
                if !asking {
                    return Err(InferenceError::Forbidden);
                }
                &["CONNECTION_EDIT"]
            }
            AgentReference::Change(Reference::TeamSet) => &["TEAM_ACCESS", "TEAM_MEMBERS_EDIT"],
            AgentReference::Change(
                Reference::AvatarDelete | Reference::AvatarSet | Reference::AvatarGenerate
                | Reference::ProfileUpdate | Reference::Archive | Reference::AgentCreate,
            ) => &[],
            AgentReference::Change(op) => {
                if !global_delegation {
                    return Err(InferenceError::Forbidden);
                }
                if op.group() {
                    &["AGENT_MANAGE_ALL", "TEAM_ACCESS", "TEAM_EDIT"]
                } else {
                    &["AGENT_MANAGE_ALL"]
                }
            }
            AgentReference::Groups | AgentReference::Memberships => &["TEAM_ACCESS"],
            AgentReference::Blockers => &["WORK_EDIT"],
            AgentReference::Options | AgentReference::Titles | AgentReference::Harness
            | AgentReference::SetHarness | AgentReference::ResetHarness => &[],
        };
        let mut codes = vec!["AGENT_EDIT", "AGENT_MANAGE_ALL"];
        codes.extend_from_slice(extra);
        let grants = authorize::lock_granted_codes_in(tx, manager, None, &codes)
            .await
            .map_err(|_| InferenceError::Storage)?;
        if !grants.contains("AGENT_EDIT") || !extra.iter().all(|&code| grants.contains(code)) {
            return Err(InferenceError::Forbidden);
        }
        let global_manager = grants.contains("AGENT_MANAGE_ALL");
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

    pub(crate) async fn authorize_observation(
        &self, tx: &mut Tx<'_>,
        args: &Map<String, Value>,
        result: &Value,
    ) -> Result<(), InferenceError> {
        if matches!(
            self.query,
            AgentReference::Titles | AgentReference::Groups | AgentReference::Options
        ) {
            return Ok(());
        }
        let target = args
            .get("agent_id")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(InferenceError::Forbidden)?;
        self.target(tx, target).await?;
        if self.query == AgentReference::Harness {
            return crate::app::harnesses::authorize_harness_receipt(tx, target, result).await;
        }
        if self.query == AgentReference::Blockers {
            return crate::app::harnesses::authorize_agent_work_blockers(tx, target, result).await;
        }
        if let AgentReference::Account(read) = self.query {
            crate::app::services::agent_connections::authorize_observation(
                tx,
                read,
                target,
                &Value::Object(args.clone()),
                result,
            )
            .await?;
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

async fn has_all(tx: &mut Tx<'_>, manager: i32, codes: &[&str]) -> Result<bool, InferenceError> {
    let grants = authorize::lock_granted_codes_in(tx, manager, None, codes)
        .await
        .map_err(|_| InferenceError::Storage)?;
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
                let result = self.persist_reference(tx, change, Value::Object(args), encryption).await?;
                // This may still be an approval savepoint. Only the outer
                // commit publishes the invalidation.
                let tables: &[&str] = match change {
                    Reference::GroupCreate | Reference::GroupUpdate => &["agent_groups"],
                    Reference::GroupDelete => &["agent_groups", "agent_teams"],
                    Reference::TitleCreate | Reference::TitleDelete | Reference::TitleUpdate => &["titles"],
                    Reference::TeamSet => &["agent_teams"],
                    Reference::AvatarDelete | Reference::AvatarSet | Reference::AvatarGenerate => &["agents"],
                    Reference::ProfileUpdate => &["agents", "agent_teams"],
                    Reference::AgentCreate | Reference::Archive => &["agents", "agent_teams", "connections"],
                    Reference::AccountCreate | Reference::AccountDelete | Reference::AccountFunction
                    | Reference::AccountRemoveParam | Reference::AccountParams | Reference::AccountUpdate => return Ok(result),
                };
                store::stage(tx, tables).await.map_err(|_| InferenceError::Storage)?;
                return Ok(result);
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
        let result = harnesses::change_admin_harness(
            tx,
            id,
            self.manager,
            self.global_manager,
            choice,
            encryption.ok_or(InferenceError::Forbidden)?,
        )
        .await?;
        store::stage(tx, &["agents"]).await.map_err(|_| InferenceError::Storage)?;
        Ok(result)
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
                "properties":{"agent_id":{"type":"integer"},"driver_code":{"type":"string","enum":["internal"],"default":"internal"}}});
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
    lock_shared_teams(tx, caller, &[id]).await
}

/// Pin one live common team per peer without loading the team's whole roster.
/// The caller has already checked management of each target agent.
pub(crate) async fn lock_shared_teams(
    tx: &mut Tx<'_>,
    caller: i32,
    ids: &[i32],
) -> Result<(), InferenceError> {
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
    .map_err(|_| InferenceError::Storage)?;
    if granted != ids {
        return Err(InferenceError::Forbidden);
    }
    Ok(())
}
