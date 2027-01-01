//! A reply session is bound to the identity that Messenger locked for this
//! incoming turn. No caller-supplied room or account can redirect a reply.
use super::{Reply, Tx, Uuid, Value};
use crate::app::process::capabilities::CapabilityError;
use crate::core::events::Request as Event;

#[derive(sqlx::FromRow)]
pub struct Choice {
    pub reference: String,
    pub title: String,
    pub body: String,
    pub metadata: Value,
}

#[derive(sqlx::FromRow)]
pub struct Request {
    pub id: Uuid,
    pub metadata: Value,
    pub status: String,
    pub resolution: Option<Value>,
    pub title: String,
    pub body: String,
    pub prompt_message_id: Option<String>,
}

type Handler<H> = Event<Box<H>>;
type Answer<'a, T> = Reply<'a, Result<T, CapabilityError>>;

pub struct Participant {
    pub user: i32,
    pub pending: Handler<dyn for<'a, 't> Fn((&'a mut Tx<'t>, i64)) -> Answer<'a, Vec<Choice>> + Send + Sync>,
    pub request: Handler<dyn for<'a, 't> Fn((&'a mut Tx<'t>, &'a str, Option<Uuid>)) -> Answer<'a, Request> + Send + Sync>,
    pub verify_recipient: Handler<dyn for<'a, 't> Fn((&'a mut Tx<'t>, i32)) -> Answer<'a, ()> + Send + Sync>,
    pub resolve: Handler<dyn for<'a, 't> Fn((&'a mut Tx<'t>, &'a Request, &'a Value)) -> Answer<'a, ()> + Send + Sync>,
    pub reply_media: Handler<dyn for<'a, 't> Fn((&'a mut Tx<'t>, Uuid, Uuid, &'a str)) -> Answer<'a, Option<String>> + Send + Sync>,
    pub contribution: Handler<dyn for<'a, 't> Fn((&'a mut Tx<'t>, Uuid)) -> Answer<'a, Value> + Send + Sync>,
    pub remember_contribution: Handler<dyn for<'a, 't> Fn((&'a mut Tx<'t>, &'a Request, Uuid)) -> Answer<'a, ()> + Send + Sync>,
    pub earlier_answers: Handler<dyn for<'a, 't> Fn((&'a mut Tx<'t>, &'a Request, Uuid)) -> Answer<'a, Vec<String>> + Send + Sync>,
}

impl Participant {
    pub fn new(user: i32) -> Self {
        Self {
            user,
            pending: Event::new("process.question_pending_requested"),
            request: Event::new("process.question_request_requested"),
            verify_recipient: Event::new("process.question_verify_recipient_requested"),
            resolve: Event::new("process.question_resolve_requested"),
            reply_media: Event::new("process.question_reply_media_requested"),
            contribution: Event::new("process.question_contribution_requested"),
            remember_contribution: Event::new("process.question_remember_contribution_requested"),
            earlier_answers: Event::new("process.question_earlier_answers_requested"),
        }
    }

    pub async fn pending(&self, tx: &mut Tx<'_>, offset: i64) -> Result<Vec<Choice>, CapabilityError> {
        self.pending.emit((tx, offset)).await.map_err(|_| CapabilityError::Storage)?
    }

    pub async fn request(&self, tx: &mut Tx<'_>, reference: &str, round: Option<Uuid>) -> Result<Request, CapabilityError> {
        self.request.emit((tx, reference, round)).await.map_err(|_| CapabilityError::Storage)?
    }

    pub async fn verify_recipient(&self, tx: &mut Tx<'_>, agent: i32) -> Result<(), CapabilityError> {
        self.verify_recipient.emit((tx, agent)).await.map_err(|_| CapabilityError::Storage)?
    }

    pub async fn resolve(&self, tx: &mut Tx<'_>, request: &Request, data: &Value) -> Result<(), CapabilityError> {
        self.resolve.emit((tx, request, data)).await.map_err(|_| CapabilityError::Storage)?
    }

    pub async fn reply_media(&self, tx: &mut Tx<'_>, round: Uuid, attempt: Uuid, uri: &str) -> Result<Option<String>, CapabilityError> {
        self.reply_media.emit((tx, round, attempt, uri)).await.map_err(|_| CapabilityError::Storage)?
    }

    pub async fn contribution(&self, tx: &mut Tx<'_>, round: Uuid) -> Result<Value, CapabilityError> {
        self.contribution.emit((tx, round)).await.map_err(|_| CapabilityError::Storage)?
    }

    pub async fn remember_contribution(&self, tx: &mut Tx<'_>, request: &Request, round: Uuid) -> Result<(), CapabilityError> {
        self.remember_contribution.emit((tx, request, round)).await.map_err(|_| CapabilityError::Storage)?
    }

    pub async fn earlier_answers(&self, tx: &mut Tx<'_>, request: &Request, current: Uuid) -> Result<Vec<String>, CapabilityError> {
        self.earlier_answers.emit((tx, request, current)).await.map_err(|_| CapabilityError::Storage)?
    }
}

pub static PENDING: Event<
    for<'a,'t> fn((&'a mut Tx<'t>, Uuid, i32, i32, bool, Uuid, Option<String>)) -> super::DbReply<'a, bool>,
> = Event::new("process.question_pending_confirmation_requested");
pub static RESOLUTION: Event<
    for<'a> fn((&'a mut sqlx::PgConnection, Uuid, i32, bool, Uuid)) -> super::DbReply<'a, Option<Value>>,
> = Event::new("process.question_resolution_requested");
