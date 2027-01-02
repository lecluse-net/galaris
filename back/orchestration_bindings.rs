//! Bind the requested execution capabilities once at compile time.
//! Each consumer owns its signature. Only the server imports both sides.
mod conversation {
    #[cfg(test)]
    pub(crate) use crate::app::orchestration::execution::{Context, get};
    use crate::app::{
        inference::store::{InferenceAuthority, InferenceStore, StoreError},
        orchestration::execution,
    };
    use serde_json::Value;
    use uuid::Uuid;

    pub(crate) async fn submit(
        store: &InferenceStore,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        run: Uuid,
        payload: &Value,
        authority: &InferenceAuthority,
        deadline: Option<chrono::DateTime<chrono::Utc>>,
        dispatch: Value,
    ) -> Result<Uuid, StoreError> {
        let (profile, command) =
            execution::Profile::bind(store, tx, run, payload, authority, deadline, dispatch)?;
        execution::submit(profile, command)
            .await
            .map(|_| run)
            .map_err(|error| error.store_error())
    }
}

// Each listed interface is checked against its implementation in Orchestration.
macro_rules! bind {
    ($layer:ident::$owner:ident { $($(#[$attr:meta])* $($path:ident)::+),+ $(,)? }) => {
        $(
            $(#[$attr])*
            crate::$layer::$owner::execution_port::$($path)::+::connect!(
                crate::$layer::$owner::execution_port::$($path)::+,
                crate::app::orchestration::$($path)::+
            );
        )*
    };
}

bind!(app::calendar {
    #[cfg(test)]
    checkpoint::effects,
    work::scheduled_admission,
});

bind!(app::chat {
    #[cfg(test)]
    analysis_read,
    #[cfg(test)]
    analysis_read::analyze,
    #[cfg(test)]
    approval_checks,
    #[cfg(test)]
    execution,
    #[cfg(test)]
    execution::catalogue,
    #[cfg(test)]
    execution::wire,
    work::chat_admission,
    work::execution,
});

crate::app::conversation::execution_port::execution::connect!(
    crate::app::conversation::execution_port::execution,
    crate::orchestration_bindings::conversation
);
bind!(app::conversation {
    checkpoint,
    checkpoint::effects,
    claude,
    claude_execution,
    events,
    #[cfg(test)]
    execution::wire,
    #[cfg(test)]
    scheduler,
    work,
    work::chat_admission,
    work::chat_admission::replacement,
    work::inference,
    #[cfg(test)]
    work::native_router,
    #[cfg(test)]
    work::native_text,
    work::native_text::delegation,
    #[cfg(test)]
    work::native_text::historical,
    work::progress::conversation,
    work::resources,
    work::result_content,
});

bind!(app::file_share {
    work::resources,
});

bind!(app::goal {
    work,
    work::goal_outcome,
    #[cfg(test)]
    work::native_text,
    work::native_text::input,
    work::scheduled_admission::referrer,
});

bind!(app::harnesses {
    #[cfg(test)]
    work::native_router,
});

bind!(app::lab {
    work,
    work::result_content,
});

crate::app::mcp::execution_port::connect!(
    crate::app::mcp::execution_port,
    crate::app::orchestration
);
bind!(app::mcp {
    analysis_read,
    #[cfg(test)]
    analysis_read::analyze,
    checkpoint::effects,
    execution::catalogue,
    work,
    work::execution,
    work::execution::checkpoint,
    work::inference,
    work::inference::process_operation,
    work::inference::tool_effects,
    work::inference::tool_effects::service_skill,
    work::native_text::delegation,
    work::progress,
    work::progress::amendment,
    work::progress::control,
    work::progress::conversation,
    work::progress::external,
    work::skill_admission,
});

crate::app::memory::execution_port::connect!(
    crate::app::memory::execution_port,
    crate::app::orchestration
);
bind!(app::memory { work, });

bind!(app::messenger {
    #[cfg(test)]
    work::execution,
});

bind!(app::process {
    #[cfg(test)]
    work::native_text,
    #[cfg(test)]
    work::native_text::input,
});

bind!(app::services {
    analysis_read,
    analysis_read::analyze,
    checkpoint::effects,
    #[cfg(test)]
    claude,
    work,
    work::execution,
    work::inference,
    work::inference::tool_effects,
    work::inference::tool_effects::service_skill,
    work::native_text,
    work::service_deleted,
    work::skill_admission,
});

bind!(app::skill {
    #[cfg(test)]
    checkpoint::effects,
    #[cfg(test)]
    work::execution,
    #[cfg(test)]
    work::native_router,
    #[cfg(test)]
    work::skill_admission,
});

bind!(bridge::mail {
    work,
    work::native_router,
});

crate::app::harnesses::execution_port::work::connect!(
    crate::app::harnesses::execution_port::work,
    crate::app::work
);
crate::app::harnesses::execution_port::principal::connect!(
    crate::app::harnesses::execution_port::principal,
    crate::app::mcp::system
);
