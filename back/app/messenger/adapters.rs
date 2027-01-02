//! A request borrows the caller's transaction or transport lifetime. Each
//! operation has exactly one responder, including sends with a delivery ID.
use super::{
    external_delivery::{Anchor, DeliveryError},
    external_ingress::{Scope, input::ExternalInput},
    remote::{Account, Reply as Directory},
};
use crate::{
    app::inference::contracts::InferenceError,
    core::{crypto::Encryption, events::{Reply, Request}, http::AppState},
};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

type Tx<'t> = Transaction<'t, Postgres>;
type Binding = [u8; 32];
type Identity = Option<(String, String)>;

// The issuing bridge keeps its evidence private and checks the account again
// inside the caller's new transaction.
pub(crate) trait ArchiveProof<I: ?Sized>: Send + Sync {
    fn scope(&self) -> Scope;
    fn matches_account(&self, scope: Scope, fingerprint: &Binding, identity: Option<&I>) -> bool;
}

pub(crate) trait Session: Send + Sync {
    fn current<'a>(&'a self, tx: &'a mut Tx<'_>, key: &'a Encryption) -> Reply<'a, bool>;
}

macro_rules! operation {
    ($event:ident, $name:literal, $call:ident, <$first:lifetime $(, $lt:lifetime)*>, ($($arg:ident: $ty:ty),+), $out:ty) => {
        pub(crate) static $event: Request<for<$first $(, $lt)*> fn(($($ty,)+)) -> Reply<$first, $out>> =
            Request::new($name);

        pub(crate) async fn $call<$first $(, $lt)*>($($arg: $ty),+) -> $out {
            #[cfg(test)]
            crate::bind_domain_adapters();
            $event.emit(($($arg,)+)).await.expect("registered messaging adapter")
        }
    };
}

pub(crate) mod matrix {
    use super::*;
    operation!(RECEIVE_CONNECTION, "messenger.matrix_receive_connection", receive_connection, <'a>,
        (state: &'a AppState, scope: Scope), ());
    operation!(QUERY, "messenger.matrix_query", query, <'a>,
        (account: &'a Account, query: Option<&'a str>), Option<Directory>);
    operation!(DOWNLOAD, "messenger.matrix_download", download, <'a>,
        (account: &'a Account, content: &'a str), Option<reqwest::Response>);
    operation!(ADMITTED_ROOM_BINDING, "messenger.matrix_admitted_room_binding", admitted_room_binding, <'a, 't>,
        (tx: &'a mut Tx<'t>, scope: Scope, key: &'a Encryption, room: &'a str, sender: &'a str, bot: &'a str, direct: bool), Result<Binding, InferenceError>);
    operation!(ADMITTED_BINDING, "messenger.matrix_admitted_binding", admitted_binding, <'a, 't>,
        (tx: &'a mut Tx<'t>, scope: Scope, key: &'a Encryption, room: &'a str, sender: &'a str, bot: &'a str), Result<Binding, InferenceError>);
    operation!(REPLY_TO_ADMITTED, "messenger.matrix_reply_to_admitted", reply_to_admitted, <'a>,
        (state: &'a AppState, scope: Scope, source: Uuid, delivery: Uuid, text: &'a str, proof: Binding), Option<Vec<Uuid>>);
}

pub(crate) mod telegram {
    pub(crate) type Proof = Box<dyn super::ArchiveProof<str>>;
    use super::*;
    operation!(RECEIVE_CONNECTION, "messenger.telegram_receive_connection", receive_connection, <'a>,
        (state: &'a AppState, scope: Scope), ());
    operation!(CHECK_CONNECTION, "messenger.telegram_check_connection", check_connection, <'a>,
        (state: &'a AppState, scope: Scope), Identity);
    operation!(OBSERVED_BINDING, "messenger.telegram_observed_binding", observed_binding, <'a, 't>,
        (tx: &'a mut Tx<'t>, scope: Scope, key: &'a Encryption, row: &'a ExternalInput), Result<Binding, InferenceError>);
    operation!(ADMITTED_BINDING, "messenger.telegram_admitted_binding", admitted_binding, <'a, 't>,
        (tx: &'a mut Tx<'t>, scope: Scope, key: &'a Encryption, room: &'a str, sender: &'a str, bot: &'a str), Result<Binding, InferenceError>);
    operation!(REPLY_TO_ADMITTED, "messenger.telegram_reply_to_admitted", reply_to_admitted, <'a>,
        (state: &'a AppState, scope: Scope, source: Uuid, delivery: Uuid, text: &'a str, proof: Binding), Option<Vec<Uuid>>);
    operation!(VERIFY_ARCHIVE, "messenger.telegram_verify_archive", verify_archive, <'a>,
        (state: &'a AppState, scope: Scope), Option<Proof>);
    operation!(DOWNLOAD, "messenger.telegram_download", download, <'a>,
        (state: &'a AppState, scope: Scope, id: &'a str, limit: u64), Option<(Proof, reqwest::Response)>);
    operation!(CURRENT_MANY, "messenger.telegram_current_many", current_many, <'a>,
        (db: &'a mut PgConnection, agent: i32, key: &'a Encryption, proofs: &'a [&'a Proof]), Result<Vec<i32>, sqlx::Error>);
}

pub(crate) mod whatsapp {
    pub(crate) type Proof = Box<dyn super::ArchiveProof<url::Url>>;
    pub(crate) fn global_webhook() -> axum::routing::MethodRouter<super::AppState> {
        (super::routes().global_webhook)()
    }
    pub(crate) fn service_webhook() -> axum::routing::MethodRouter<super::AppState> {
        (super::routes().service_webhook)()
    }
    use super::*;
    operation!(ADMITTED_BINDING, "messenger.whatsapp_admitted_binding", admitted_binding, <'a, 't>,
        (tx: &'a mut Tx<'t>, scope: Scope, key: &'a Encryption, room: &'a str, sender: &'a str, bot: &'a str), Result<Binding, DeliveryError>);
    operation!(REPLY_TO_ADMITTED, "messenger.whatsapp_reply_to_admitted", reply_to_admitted, <'a>,
        (state: &'a AppState, scope: Scope, source: Uuid, delivery: Uuid, text: &'a str, proof: Binding), Option<Vec<Uuid>>);
    operation!(VERIFY_ARCHIVE, "messenger.whatsapp_verify_archive", verify_archive, <'a>,
        (state: &'a AppState, scope: Scope), Option<Proof>);
    operation!(DOWNLOAD, "messenger.whatsapp_download", download, <'a>,
        (state: &'a AppState, scope: Scope, id: &'a str, limit: u64), Option<(Proof, reqwest::Response)>);
    operation!(CURRENT_MANY, "messenger.whatsapp_current_many", current_many, <'a>,
        (db: &'a mut PgConnection, agent: i32, key: &'a Encryption, proofs: &'a [&'a Proof]), Result<Vec<i32>, sqlx::Error>);
    operation!(CURRENT_NUMBER, "messenger.whatsapp_current_number", current_number, <'a>,
        (db: &'a mut PgConnection, scope: Scope, key: &'a Encryption, proof: &'a Proof), Result<Option<String>, sqlx::Error>);
}

pub(crate) mod one_bot {
    pub(crate) fn reverse_socket() -> axum::routing::MethodRouter<super::AppState> {
        (super::routes().reverse_socket)()
    }
    use super::*;
    operation!(ADMITTED_BINDING, "messenger.one_bot_admitted_binding", admitted_binding, <'a, 't>,
        (tx: &'a mut Tx<'t>, scope: Scope, key: &'a Encryption, room: &'a str, sender: &'a str, bot: &'a str, direct: bool), Result<Binding, DeliveryError>);
    operation!(REPLY_TO_ADMITTED, "messenger.one_bot_reply_to_admitted", reply_to_admitted, <'a>,
        (state: &'a AppState, scope: Scope, source: Uuid, delivery: Uuid, text: &'a str, proof: Binding), Option<Vec<Uuid>>);
    operation!(REPLY, "messenger.one_bot_reply", reply, <'a>,
        (state: &'a AppState, scope: Scope, source: Uuid, delivery: Uuid, text: &'a str, proof: Binding), Option<Vec<Uuid>>);
    operation!(PROOF, "messenger.one_bot_proof", proof, <'a, 't>,
        (tx: &'a mut Tx<'t>, scope: Scope, key: &'a Encryption, platform: &'a str, anchor: &'a Anchor), Result<Binding, DeliveryError>);
    operation!(DIRECTORY_WITH_PROOF, "messenger.one_bot_directory_with_proof", directory_with_proof, <'a>,
        (state: &'a AppState, scope: Scope, query: Option<&'a str>), Option<(Box<dyn Session>, Directory)>);
    operation!(DIRECTORY, "messenger.one_bot_directory", directory, <'a>,
        (state: &'a AppState, scope: Scope, query: Option<&'a str>), Option<Directory>);
    operation!(DOWNLOAD, "messenger.one_bot_download", download, <'a>,
        (state: &'a AppState, scope: Scope, identity: &'a str, id: &'a str, limit: u64), Option<(Box<dyn Session>, Vec<u8>)>);
}

pub(crate) mod mail;

type Route = fn() -> axum::routing::MethodRouter<AppState>;
pub(crate) struct Routes {
    pub archive_identity: fn(Scope, &str, &str) -> String,
    pub global_webhook: Route,
    pub service_webhook: Route,
    pub reverse_socket: Route,
}

pub(crate) static ROUTES: std::sync::OnceLock<Routes> = std::sync::OnceLock::new();

pub(super) fn routes() -> &'static Routes {
    #[cfg(test)]
    crate::bind_domain_adapters();
    ROUTES.get().expect("messaging routes registered")
}
