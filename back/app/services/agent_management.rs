//! Route delegated administration to the domain that owns each operation.
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use crate::{
    app::{
        agent::directory::{DirectoryError, management::{self, Change, Read, Scope, has_all}},
        services::native_capabilities::{AgentReference, Reference},
    },
    core::store,
};

const INVALID: DirectoryError =
    DirectoryError::InvalidRequest("Invalid agent administration arguments.");
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct Permit {
    query: AgentReference,
    scope: Scope,
}

impl Permit {
    pub(crate) fn scope(&self) -> (i32, bool, bool) {
        self.scope.scope()
    }

    pub(crate) fn schema(&self) -> Value {
        schema(self.query)
    }

    pub(crate) async fn authorize(
        tx: &mut Tx<'_>,
        caller: i32,
        query: AgentReference,
    ) -> Result<(i32, i32, Self), DirectoryError> {
        Self::authorize_with_mode(tx, caller, query, false).await
    }
    pub(crate) fn scope_hash(&self) -> Result<[u8; 32], DirectoryError> {
        use sha2::{Digest, Sha256};
        Ok(
            Sha256::digest(serde_json::to_vec(&self.scope()).map_err(|_| DirectoryError::Storage)?)
                .into(),
        )
    }
    pub(crate) async fn authorize_with_mode(
        tx: &mut Tx<'_>,
        caller: i32,
        query: AgentReference,
        asking: bool,
    ) -> Result<(i32, i32, Self), DirectoryError> {
        let (service, connection, global_delegation) = query.account(tx, caller, asking).await?;
        let extra: &[&str] = match query {
            AgentReference::Account(_) => &["CONNECTION_EDIT"],
            AgentReference::Change(op) if op.account() => {
                if !asking {
                    return Err(DirectoryError::Forbidden);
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
                    return Err(DirectoryError::Forbidden);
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
        let scope = Scope::authorize(tx, caller, global_delegation, extra).await?;
        Ok((service, connection, Self { query, scope }))
    }

    pub(crate) async fn target(&self, tx: &mut Tx<'_>, id: i32) -> Result<(), DirectoryError> {
        self.scope.target(tx, id).await
    }

    pub(crate) fn append_voices(
        &self,
        page: &mut Value,
        voices: Vec<(i32, String, String)>,
    ) -> Result<(), DirectoryError> {
        if self.query != AgentReference::Options {
            return Err(DirectoryError::Forbidden);
        }
        self.scope.append_voices(page, voices)
    }

    pub(crate) async fn authorize_observation(
        &self, tx: &mut Tx<'_>,
        args: &Map<String, Value>,
        result: &Value,
    ) -> Result<(), DirectoryError> {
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
            .ok_or(DirectoryError::Forbidden)?;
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
    ) -> Result<Value, DirectoryError> {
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
                    self.scope().0,
                    self.scope().1,
                    encryption_configured,
                )
                .await
            } else {
                crate::app::harnesses::get_agent_work_blockers(tx, id).await
            };
        }
        let read = match self.query {
            AgentReference::Options => Read::Options,
            AgentReference::Memberships => Read::Memberships,
            AgentReference::Titles => Read::Titles,
            _ => Read::Groups,
        };
        self.scope.read(tx, read, args).await
    }
}

impl Permit {
    pub(crate) async fn call(
        &self,
        tx: &mut Tx<'_>,
        args: Map<String, Value>,
        encryption: Option<&crate::core::crypto::Encryption>,
    ) -> Result<Value, DirectoryError> {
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
                store::stage(tx, tables).await.map_err(|_| DirectoryError::Storage)?;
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
                    Some(value) => value.as_str().ok_or(INVALID)?,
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
            self.scope().0,
            self.scope().1,
            choice,
            encryption.ok_or(DirectoryError::Forbidden)?,
        )
        .await?;
        store::stage(tx, &["agents"]).await.map_err(|_| DirectoryError::Storage)?;
        Ok(result)
    }

    pub(crate) async fn verify_change(
        &self,
        tx: &mut Tx<'_>,
        agent: i32,
        result: &Value,
        encryption_configured: bool,
    ) -> Result<(), DirectoryError> {
        self.target(tx, agent).await?;
        let mut current = crate::app::harnesses::get_admin_harness(
            tx,
            agent,
            self.scope().0,
            self.scope().1,
            encryption_configured,
        )
        .await?;
        current["operation_status"] = json!("completed");
        (current == *result)
            .then_some(())
            .ok_or(DirectoryError::Forbidden)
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
                "properties":{"agent_id":{"type":"integer"},"driver_code":{"type":"string","description":"internal or claude_embedded","default":"internal"}}});
    }
    if matches!(query, AgentReference::Harness | AgentReference::Blockers) {
        return json!({"type":"object","additionalProperties":false,"required":["agent_id"],
                "properties":{"agent_id":{"type":"integer"}}});
    }
    let mut schema = json!({"type":"object","additionalProperties":false,"properties":{
        "skip":{"type":"integer","minimum":0,"default":0},
        "limit":{"type":"integer","minimum":1,"default":50}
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

mod references;
pub(crate) use references::reference_target;
