//! Voice owns the session and its lifetime. The transport runs inside that lifetime.
use super::{Account, AppState, Arc, Call, Scope, outgoing::Dial};
use crate::core::events::{Reply, Request};
use tokio_util::sync::CancellationToken;

type Listen = (AppState, Scope, Arc<Account>, CancellationToken);
type Outgoing<'a> = (
    &'a AppState, Scope, Arc<Account>, &'a CancellationToken,
    &'a str, &'a str, &'a str, &'a Dial, &'a mut Call,
);

pub(crate) static LISTEN: Request<fn(Listen) -> Reply<'static, ()>> =
    Request::new("voice.matrix_listen");
pub(crate) static DIAL: Request<for<'a> fn(Outgoing<'a>) -> Reply<'a, bool>> =
    Request::new("voice.matrix_dial");

#[cfg(test)]
pub(crate) struct Fixture;

#[cfg(test)]
pub(crate) trait LocalPeer {
    async fn with_local_peer<F: Future>(task: F) -> F::Output;
}
