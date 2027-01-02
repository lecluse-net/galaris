//! Use the same task-local HTTP peers and account identity as the live adapters.
crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {
        fn polling_peer() -> &'static tokio::task::LocalKey<String>;
        fn archive_peer() -> &'static tokio::task::LocalKey<String>;
        fn matrix_account_binding(base: &str, user: &str) -> String;
    }
    async {}
}
