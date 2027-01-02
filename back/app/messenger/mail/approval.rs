//! The approval journal keeps the original signed payload. Only Messenger
//! selects the mail adapter and decides whether a sent copy must be saved.
use super::mail;
use crate::core::events::Reply;
use serde::{Deserialize, Serialize};
use crate::{
    app::{inference::contracts::InferenceError, messenger::mail_tools::Read},
    core::crypto::Encryption,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(crate) struct Proposal(Payload);

impl From<Payload> for Proposal {
    fn from(value: Payload) -> Self {
        Self(value)
    }
}

impl Proposal {
    pub(crate) fn account(&self) -> i32 {
        self.0.account
    }

    pub(crate) fn service(&self) -> i32 {
        self.0.service
    }

    pub(crate) fn delegate(&self) -> Option<i32> {
        self.0.delegate
    }

    pub(crate) fn operation(&self) -> Read {
        self.0.operation()
    }

    pub(crate) fn selector(&self) -> Value {
        self.0.selector()
    }

    pub(crate) fn preview(&self) -> String {
        self.0.preview()
    }

    pub(crate) async fn snapshot(
        &self, tx: &mut Tx<'_>, key: &Encryption, agent: i32,
    ) -> Result<Value, InferenceError> {
        self.0.validate(tx, key, agent).await?;
        Ok(json!({"config": self.0.configuration, "receipt": self.0.receipt}))
    }

    pub(crate) async fn attach(&self, tx: &mut Tx<'_>, id: Uuid) -> Result<(), InferenceError> {
        mail::attach(&self.0, tx, id).await
    }

    pub(crate) async fn reject(&self, tx: &mut Tx<'_>, id: Uuid) -> Result<(), InferenceError> {
        mail::reject(&self.0, tx, id).await
    }

    pub(crate) async fn approve(&self, tx: &mut Tx<'_>, id: Uuid) -> Result<Value, InferenceError> {
        mail::approve(&self.0, tx, id).await
    }

    pub(crate) async fn edit(
        &self, tx: &mut Tx<'_>, key: &Encryption, agent: i32,
    ) -> Result<Edit, InferenceError> {
        mail::edit(&self.0, tx, key, agent).await.map(Edit)
    }
}

pub(crate) struct Edit(Box<dyn EditPlan>);

impl Edit {
    pub(crate) fn requires_source(&self) -> bool {
        self.0.requires_source()
    }

    pub(crate) async fn verify_source(&self) -> Result<(), InferenceError> {
        self.0.verify_source().await
    }

    pub(crate) async fn claim_edit(&self, tx: &mut Tx<'_>, id: Uuid) -> Result<(), InferenceError> {
        self.0.claim_edit(tx, id).await
    }

    pub(crate) async fn execute(
        self, pool: &PgPool,
    ) -> Result<(Value, Option<SentCopy>), InferenceError> {
        self.0.execute(pool).await
    }
}

pub(crate) struct SentCopy(pub(crate) Box<dyn FnOnce(Value) -> Reply<'static, Value> + Send>);

impl SentCopy {
    pub(crate) async fn save(self, result: Value) -> Value {
        (self.0)(result).await
    }
}

pub(crate) trait EditPlan: Send + Sync {
    fn requires_source(&self) -> bool;
    fn verify_source(&self) -> Reply<'_, Result<(), InferenceError>>;
    fn claim_edit<'a>(&'a self, tx: &'a mut Tx<'_>, id: Uuid) -> Reply<'a, Result<(), InferenceError>>;
    fn execute(self: Box<Self>, pool: &PgPool)
        -> Reply<'_, Result<(Value, Option<SentCopy>), InferenceError>>;
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Payload {
    pub(crate) service: i32,
    pub(crate) account: i32,
    pub(crate) code: String,
    pub(crate) email: String,
    pub(crate) receipt: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delivery: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rendered: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) attachment_work: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delegate: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) mutation: Option<(
        crate::app::messenger::mail_tools::Change,
        Value,
    )>,
    pub(crate) generation: i32,
    pub(crate) reference: String,
    pub(crate) sender: String,
    pub(crate) subject: String,
    pub(crate) message_id: Option<String>,
    pub(crate) configuration: String,
}

impl Payload {
    pub(crate) fn operation(&self) -> Read {
        self.mutation
            .as_ref()
            .map(|(op, _)| Read::Change(*op))
            .unwrap_or(Read::Process)
    }
    pub(crate) fn selector(&self) -> Value {
        json!({"service_code":self.code,"account_email":self.email})
    }
    pub(crate) fn matches(&self, input: &Value) -> bool {
        if let Some((_, args)) = &self.mutation {
            return args == input;
        }
        input["message_ref"] == self.reference
            && (input["service_code"].is_null() || input["service_code"] == self.code)
            && (input["account_email"].is_null()
                || input["account_email"]
                    .as_str()
                    .is_some_and(|email| email.trim().to_lowercase() == self.email.to_lowercase()))
    }
    pub(crate) fn preview(&self) -> String {
        if let Some((op, args)) = &self.mutation {
            return format!(
                "{} · {} · {} · {}",
                self.code,
                self.email,
                op.tool().name,
                self.rendered.as_ref().unwrap_or(args)
            );
        }
        format!(
            "{} · {} · {} · {}",
            self.code, self.email, self.sender, self.subject
        )
    }
    pub(crate) fn result(&self, status: &str) -> Value {
        json!({"status":status,"receipt_id":self.receipt,"message_ref":self.reference})
    }

    pub(crate) async fn validate(
        &self, tx: &mut Tx<'_>, key: &Encryption, agent: i32,
    ) -> Result<(), InferenceError> {
        mail::validate(self, tx, key, agent).await
    }
}
