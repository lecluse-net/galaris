//! Contracts for the authenticated embedded tool transcript.
use super::{
    contracts::InferenceError, round_requests::DeepClaim, source_requests::ConversationImage,
};
use crate::core::{
    crypto::Encryption,
    events::{Reply, Request},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ToolExchange {
    pub id: String,
    pub arguments: Map<String, Value>,
    pub content: String,
}

#[derive(Serialize)]
pub(crate) struct ToolHistoryEntry {
    pub id: String,
    pub arguments: Map<String, Value>,
    pub content: String,
    pub is_error: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DirectoryRead {
    List,
    Members,
    Agents,
}

pub(crate) struct Directory {
    pub description: fn(DirectoryRead) -> &'static str,
    pub schema: fn(DirectoryRead) -> Value,
    pub name: fn(DirectoryRead) -> &'static str,
    pub wire_name: fn(DirectoryRead) -> &'static str,
    pub valid: fn(DirectoryRead, &Value) -> bool,
    pub member_team_id: fn(&Map<String, Value>) -> Option<i64>,
    pub commitment: fn(&[ToolHistoryEntry], DirectoryRead) -> Result<[u8; 32], InferenceError>,
}

pub(crate) static DIRECTORY: std::sync::OnceLock<Directory> = std::sync::OnceLock::new();
fn directory() -> &'static Directory {
    #[cfg(test)]
    crate::bind_domain_adapters();
    DIRECTORY.get().expect("directory bound at startup")
}

impl DirectoryRead {
    const ALL: [Self; 3] = [Self::List, Self::Members, Self::Agents];
    pub fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|read| read.wire_name() == name)
    }
    pub fn wire_name(self) -> &'static str {
        (directory().wire_name)(self)
    }
    pub fn name(self) -> &'static str {
        (directory().name)(self)
    }
    pub fn schema(self) -> Value {
        (directory().schema)(self)
    }
    pub fn description(self) -> &'static str {
        (directory().description)(self)
    }
    pub fn valid_arguments(self, args: &Value) -> bool {
        (directory().valid)(self, args)
    }
    pub fn member_team_id(args: &Map<String, Value>) -> Option<i64> {
        (directory().member_team_id)(args)
    }
}

pub(super) fn tool_history_commitment(
    history: &[ToolHistoryEntry],
) -> Result<[u8; 32], InferenceError> {
    tool_history_commitment_for(history, DirectoryRead::List)
}
pub(super) fn tool_history_commitment_for(
    history: &[ToolHistoryEntry],
    read: DirectoryRead,
) -> Result<[u8; 32], InferenceError> {
    (directory().commitment)(history, read)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DirectoryReads(u8);
impl DirectoryReads {
    pub const NONE: Self = Self(0);
    pub const LIST: Self = Self(1);
    #[cfg(test)]
    pub const MEMBERS: Self = Self(2);
    pub fn insert(&mut self, read: DirectoryRead) -> bool {
        let added = !self.contains(read);
        self.0 |= 1 << (read as u8);
        added
    }
    pub fn contains(self, read: DirectoryRead) -> bool {
        self.0 & (1 << (read as u8)) != 0
    }
    pub fn iter(self) -> impl Iterator<Item = DirectoryRead> {
        DirectoryRead::ALL
            .into_iter()
            .filter(move |r| self.contains(*r))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub service_id: i32,
    pub connection_id: i32,
}
pub(crate) type PolicyScope = Binding;
impl Binding {
    pub fn scope(self) -> Self {
        self
    }
}

pub(crate) struct ToolContinuation {
    pub id: Uuid,
    pub read: DirectoryRead,
    pub commitment: [u8; 32],
}
impl ToolContinuation {
    pub fn read(&self) -> DirectoryRead {
        self.read
    }
    pub fn commitment(&self) -> [u8; 32] {
        self.commitment
    }
}

pub(crate) struct Authority {
    pub requester_user_id: Option<i32>,
    pub correlation_ref: String,
    pub request_limit: Option<u32>,
    pub lease_until: chrono::DateTime<chrono::Utc>,
    pub checkout: bool,
}
type Tx<'t> = sqlx::Transaction<'t, sqlx::Postgres>;

pub(crate) static AUTHORIZE_READ: Request<
    for<'a, 't> fn(
        (&'a mut Tx<'t>, i32, DirectoryRead),
    ) -> Reply<'a, Result<Binding, InferenceError>>,
> = Request::new("inference.authorize_read");

pub(super) async fn authorize_read(
    db: &mut Tx<'_>,
    agent: i32,
    read: DirectoryRead,
) -> Result<Binding, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_READ
        .emit((db, agent, read))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static LOCK_PROPOSAL_SCOPE: Request<
    for<'a, 't> fn(
        (&'a mut Tx<'t>, i32, DirectoryRead),
    ) -> Reply<'a, Result<Binding, InferenceError>>,
> = Request::new("inference.lock_proposal_scope");

pub(super) async fn lock_proposal_scope(
    db: &mut Tx<'_>,
    agent: i32,
    read: DirectoryRead,
) -> Result<Binding, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    LOCK_PROPOSAL_SCOPE
        .emit((db, agent, read))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static REQUIRES_APPROVAL: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, i32)) -> Reply<'a, Result<bool, InferenceError>>,
> = Request::new("inference.requires_approval");

pub(super) async fn requires_approval(db: &mut Tx<'_>, agent: i32) -> Result<bool, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    REQUIRES_APPROVAL
        .emit((db, agent))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static INITIAL_BINDING_FOR: Request<
    for<'a, 't> fn(
        (&'a mut Tx<'t>, &'a Encryption, &'a DeepClaim, DirectoryRead),
    ) -> Reply<'a, Result<Option<Binding>, InferenceError>>,
> = Request::new("inference.initial_binding_for");

pub(super) async fn initial_binding_for(
    db: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
    read: DirectoryRead,
) -> Result<Option<Binding>, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    INITIAL_BINDING_FOR
        .emit((db, key, claim, read))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static VERIFY_LIVE_LIST_HISTORY: Request<
    for<'a, 't> fn(
        (
            &'a mut Tx<'t>,
            &'a Encryption,
            &'a DeepClaim,
            &'a [ToolExchange],
        ),
    ) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("inference.verify_live_list_history");

pub(super) async fn verify_live_list_history(
    db: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
    history: &[ToolExchange],
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    VERIFY_LIVE_LIST_HISTORY
        .emit((db, key, claim, history))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static VERIFY_LIST_RECEIPTS: Request<
    for<'a, 't> fn(
        (
            &'a mut Tx<'t>,
            &'a Encryption,
            &'a DeepClaim,
            &'a [ToolExchange],
            &'a BTreeSet<i64>,
        ),
    ) -> Reply<'a, Result<(), InferenceError>>,
> = Request::new("inference.verify_list_receipts");

pub(super) async fn verify_list_receipts(
    db: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
    history: &[ToolExchange],
    missing: &BTreeSet<i64>,
) -> Result<(), InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    VERIFY_LIST_RECEIPTS
        .emit((db, key, claim, history, missing))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static VALIDATE_LIVE_DIRECTORY_RECEIPT: Request<
    for<'a, 't> fn(
        (
            &'a mut Tx<'t>,
            &'a Encryption,
            &'a DeepClaim,
            DirectoryRead,
            &'a ToolExchange,
            bool,
        ),
    ) -> Reply<'a, Result<bool, InferenceError>>,
> = Request::new("inference.validate_live_directory_receipt");

pub(super) async fn validate_live_directory_receipt(
    db: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
    read: DirectoryRead,
    receipt: &ToolExchange,
    error: bool,
) -> Result<bool, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    VALIDATE_LIVE_DIRECTORY_RECEIPT
        .emit((db, key, claim, read, receipt, error))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static OPEN_RESUME: Request<
    for<'a, 't> fn(
        (&'a mut Tx<'t>, &'a Encryption, &'a DeepClaim),
    ) -> Reply<'a, Result<ToolContinuation, InferenceError>>,
> = Request::new("inference.open_resume");

pub(super) async fn open_resume(
    db: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
) -> Result<ToolContinuation, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    OPEN_RESUME
        .emit((db, key, claim))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(crate) static AUTHORIZE_EMBEDDED: Request<
    for<'a, 't> fn(
        (
            &'a mut Tx<'t>,
            &'a Encryption,
            &'a DeepClaim,
            Option<&'a ConversationImage>,
        ),
    ) -> Reply<'a, Result<Authority, InferenceError>>,
> = Request::new("inference.authorize_embedded");

pub(super) async fn authorize_embedded(
    db: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
    image: Option<&ConversationImage>,
) -> Result<Authority, InferenceError> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    AUTHORIZE_EMBEDDED
        .emit((db, key, claim, image))
        .await
        .map_err(|_| InferenceError::Storage)?
}

pub(super) async fn initial_binding(
    db: &mut Tx<'_>,
    key: &Encryption,
    claim: &DeepClaim,
) -> Result<Option<Binding>, InferenceError> {
    initial_binding_for(db, key, claim, DirectoryRead::List).await
}

pub(crate) const TEAM_NOT_FOUND_MESSAGE: &str =
    "Team not found; refresh team_list and select a current team ID";
