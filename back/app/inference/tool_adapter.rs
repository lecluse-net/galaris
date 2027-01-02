//! The server binds the tool catalogue and its sealed evidence as one adapter.
//! Only the tool owner can interpret a grant or return a visible receipt.
use crate::{
    app::inference::{
        contracts::{AIMessage, InferenceError},
        round_requests::DeepClaim,
        turns::Tx,
        work_calls::WorkClaim,
    },
    core::crypto::Encryption,
};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

pub(crate) struct Visible {
    pub turn: Uuid,
    pub operation: Uuid,
    pub name: String,
    pub arguments: Map<String, Value>,
    pub rejected: bool,
    pub content: Value,
}

pub(crate) trait ToolAdapter {
    type Context: Send + Sync;
    type Grant: Copy
        + Eq
        + std::fmt::Debug
        + serde::Serialize
        + serde::de::DeserializeOwned
        + Send
        + Sync;
    type Tool: Clone + Eq + Send + Sync;
    type Receipt: Send + Sync;
    type Exchange: Send + Sync;
    type Definition: Send + Sync;

    fn work(claim: WorkClaim, lease_token: Uuid) -> Self::Context;
    fn deep(claim: DeepClaim, requester: i32, key: Encryption) -> Self::Context;
    fn parse(name: &str) -> Option<Self::Tool>;
    fn name(tool: &Self::Tool) -> &str;
    fn canonicalize(tool: &Self::Tool, entry: &mut Value);
    fn valid(tool: &Self::Tool, args: &Value) -> bool;
    fn matches_names<'a>(grant: Self::Grant, names: impl IntoIterator<Item = &'a str>) -> bool;
    fn exchange(
        id: String,
        tool: Self::Tool,
        input: Map<String, Value>,
        content: String,
        rejected: bool,
    ) -> Self::Exchange;
    async fn recheck(
        grant: Self::Grant,
        tx: &mut Tx<'_>,
        context: &Self::Context,
        key: &Encryption,
    ) -> Result<Vec<Self::Definition>, InferenceError>;
    async fn restore(
        grant: Self::Grant,
        tx: &mut Tx<'_>,
        context: &Self::Context,
        key: &Encryption,
        restored: Option<usize>,
        body: &mut Map<String, Value>,
        entries: &[Self::Definition],
    ) -> Result<(), InferenceError>;
    fn declaration(entry: &Self::Definition) -> (&str, &str, &Value);
    async fn verify(
        grant: Self::Grant,
        tx: &mut Tx<'_>,
        context: &Self::Context,
        key: &Encryption,
        history: &[Self::Exchange],
        body: &Map<String, Value>,
        restored: Option<usize>,
    ) -> Result<(), InferenceError>;
    async fn attest(
        pool: &PgPool,
        key: &Encryption,
        turn: Uuid,
        messages: &[AIMessage],
        tools: &[Value],
    ) -> Result<(), InferenceError>;
    async fn visible(
        db: &mut PgConnection,
        agent: i32,
        run: Uuid,
        reads: Vec<Self::Receipt>,
    ) -> Result<Vec<Visible>, sqlx::Error>;
    fn projected(value: &Value) -> Value;
    fn output(value: Value) -> Value;
    #[cfg(test)]
    fn command_fixture(name: &str) -> (Self::Grant, Value, &'static str);
}

pub(crate) type Context = <crate::inference_bindings::Bindings as ToolAdapter>::Context;
pub(crate) type ToolReceipt = <crate::inference_bindings::Bindings as ToolAdapter>::Receipt;
pub(crate) type WorkGrant = <crate::inference_bindings::Bindings as ToolAdapter>::Grant;
pub(crate) type WorkTool = <crate::inference_bindings::Bindings as ToolAdapter>::Tool;
pub(crate) type Exchange = <crate::inference_bindings::Bindings as ToolAdapter>::Exchange;
