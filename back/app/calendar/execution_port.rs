//! Operations and evidence required by calendar from the execution engine.

pub(crate) mod checkpoint {
    pub(crate) mod effects {
        #[cfg(test)]
        crate::execution_ports::execution_port! {
            types {
                type EffectCall;
            }
            constants {}
            sync {}
            async {}
        }
    }
}

pub(crate) mod work {
    pub(crate) mod scheduled_admission {
        crate::execution_ports::execution_port! {
            types {}
            constants {}
            sync {}
            async {
                async fn calendar_receipts(
                    db: &mut sqlx::PgConnection,
                    agent: i32,
                    triggers: &[uuid::Uuid],
                ) -> Result<std::collections::BTreeMap<uuid::Uuid, uuid::Uuid>, sqlx::Error>;
            }
        }
    }
}
