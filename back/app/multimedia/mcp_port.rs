//! MCP operations used by Multimedia.

crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {}
    async {
        async fn lock_visible_principal(
            db: &mut sqlx::PgConnection,
            agent: i32,
            token: i32,
        ) -> Result<Option<(i32, String)>, sqlx::Error>;
    }
}
