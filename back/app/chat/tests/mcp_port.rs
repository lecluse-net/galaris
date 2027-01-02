//! MCP operations used by Chat integration tests.

crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {}
    async {
        async fn exercise_file_search(
            pool: &sqlx::PgPool,
            agent: i32,
            role: i32,
        ) -> Result<(), Box<dyn std::error::Error>>;
    }
}

pub(crate) mod system {
    crate::execution_ports::execution_port! {
        types {}
        constants {}
        sync {}
        async {
            async fn ensure_system_token(
                pool: &sqlx::PgPool,
                agent: i32,
                key: &crate::core::crypto::Encryption,
            ) -> Result<String, crate::core::http::ApiError>;
        }
    }
}

pub(crate) mod native {
    crate::execution_ports::execution_port! {
        types {
            type Context;
            type Definition;
            type Registry;
        }
        constants {}
        sync {
            fn install_test_documentation(
                agent: i32,
                snapshot: crate::app::documentation::Snapshots,
            ) -> Registry;
        }
        async {}
    }

    pub(crate) mod desktop {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {
                fn skill(
                    definitions: &[crate::app::chat::mcp_port::native::Definition],
                ) -> Option<&'static str>;
            }
            async {}
        }
    }
}
