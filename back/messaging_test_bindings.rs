//! Bind Messenger integration tests to the real bridge fixtures.
use crate::bridge::telegram::live;
use crate::bridge::matrix::account_binding as matrix_account_binding;

fn polling_peer() -> &'static tokio::task::LocalKey<String> {
    &live::POLLING_PEER
}

fn archive_peer() -> &'static tokio::task::LocalKey<String> {
    &live::archive::ARCHIVE_PEER
}

crate::app::messenger::bridge_fixtures::connect!(
    crate::app::messenger::bridge_fixtures,
    crate::messaging_test_bindings
);
