//! MCP operations used by Project integration tests.

crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {}
    async {
        async fn exercise_project(
            pool: &sqlx::PgPool,
            agent: i32,
            connection: i32,
            project: i32,
        ) -> ();
    }
}
