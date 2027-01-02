//! Boundary between a physical call and the owner of the enclosing turn.
//! The inference queue holds opaque continuation state. Only the turn owner
//! interprets it, executes effects and decides whether to request another call.
use crate::{
    app::{
        inference::{
            contracts::{AIResult, InferenceError, InferenceRequest},
            model_admission::decision::DecisionProfileBinding,
            rig::ToolTurn,
            store::{CallAccounting, Claim, InferenceAuthority, InferenceStore, StoreError},
            worker::CallScope,
        },
        inference::tool_adapter::Context,
    },
    core::crypto::Encryption,
};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, Copy)]
pub(crate) struct Session<'a> {
    pub store: &'a InferenceStore,
    pub pool: &'a PgPool,
    pub claim: &'a Claim,
    pub request: &'a InferenceRequest,
    pub encryption: Option<&'a Encryption>,
    pub shutdown: &'a CancellationToken,
}

pub(crate) enum Resume<H> {
    Fresh,
    Waiting,
    Continue(Uuid, Box<H>),
    RestoreInterrupted(Uuid),
}

pub(crate) enum Start<'a, H> {
    Initial,
    Recover(Uuid),
    Interrupted(Uuid),
    Continue(&'a H),
}

pub(crate) struct Prepared {
    pub instructions: Option<String>,
    pub memory_trace: Option<Value>,
    pub private_preview: bool,
}

pub(crate) trait TurnDriver {
    type History;
    type Turn;
    type Pending;
    type Catalogue;
    type Memory;

    const PROCESS: &'static str;
    const SUMMARY: &'static str;

    async fn resume(session: Session<'_>) -> Result<Resume<Self::History>, InferenceError>;

    async fn memory(session: Session<'_>) -> Option<Self::Memory>;

    fn more(history: &Self::History) -> bool;

    fn wire(turn: &Self::Turn) -> ToolTurn;

    fn contains_receipts(turn: &Self::Turn) -> bool;

    async fn advance(
        session: Session<'_>,
        id: Uuid,
        history: &Self::History,
    ) -> Result<Result<Self::Pending, InferenceError>, StoreError>;

    async fn run(
        session: Session<'_>,
        action: Self::Pending,
    ) -> Result<Option<Box<Self::History>>, InferenceError>;

    async fn catalogue(
        tx: &mut Tx<'_>,
        request: &InferenceRequest,
    ) -> Result<Option<Self::Catalogue>, StoreError>;

    async fn admit(
        pool: &PgPool,
        tx: &mut Tx<'_>,
        context: Context,
        claim: &Claim,
        request: &InferenceRequest,
        start: Start<'_, Self::History>,
        encryption: Option<&Encryption>,
    ) -> Result<Option<Self::Turn>, InferenceError>;

    async fn remainder(
        tx: &mut Tx<'_>,
        claim: &Claim,
        turn: &Self::Turn,
    ) -> Result<Option<(Uuid, Box<Self::History>)>, InferenceError>;

    async fn prepare(
        tx: &mut Tx<'_>,
        claim: &Claim,
        request: &InferenceRequest,
        encryption: Option<&Encryption>,
        agent: i32,
        round: Option<Uuid>,
        requester: Option<i32>,
        turn: Option<&Self::Turn>,
        catalogue: Option<Self::Catalogue>,
        memory: Option<&Self::Memory>,
        recovering: bool,
    ) -> Result<Prepared, StoreError>;

    async fn settle(
        session: Session<'_>,
        turn: &Self::Turn,
        call_id: Uuid,
        result: &mut AIResult,
        accounting: CallAccounting,
        interrupted: bool,
        private_preview: bool,
        cancellation: &CancellationToken,
    ) -> Result<Option<Self::Pending>, StoreError>;

    async fn authorize_child(
        tx: &mut Tx<'_>,
        claim: &Claim,
        encryption: Option<&Encryption>,
        count: bool,
    ) -> Result<CallScope, InferenceError>;

    fn owns_reply_decision(
        id: Uuid,
        request: &InferenceRequest,
        authority: &InferenceAuthority,
        binding: &DecisionProfileBinding,
        stored: &Value,
    ) -> bool;

    async fn authorize_reply_decision(
        tx: &mut Tx<'_>,
        id: Uuid,
        authority: &InferenceAuthority,
        stored: &Value,
        key: Option<&Encryption>,
    ) -> Result<(), InferenceError>;

    fn owns_analysis(auth: &InferenceAuthority) -> bool;

    async fn admit_analysis(
        tx: &mut Tx<'_>,
        id: Uuid,
        auth: &InferenceAuthority,
        request: &InferenceRequest,
    ) -> Result<i32, InferenceError>;
}
