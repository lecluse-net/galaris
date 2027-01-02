//! MCP operations used by Messenger integration tests.

crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {}
    async {
        async fn exercise_archive_read(
            state: &crate::core::http::AppState,
            agent: i32,
            image: &str,
            audio: &str,
        ) -> Result<(), Box<dyn std::error::Error>>;
    }
}
