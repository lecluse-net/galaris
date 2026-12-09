//! Move historical Conversation policies to the canonical native Chat account.

use sqlx::PgConnection;

use crate::{
    app::{services, voice},
    core::dbadmin::{
        DbAdminError,
        module_actions::{ModuleAction, Phase, Requirement},
    },
};

pub(super) const MERGE_LEGACY_CONVERSATION: ModuleAction = ModuleAction {
    key: "app.chat.merge_legacy_conversation",
    phase: Phase::AfterExpand,
    checksum: "chat-conversation-service-transfer-v2",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[
        Requirement {
            table: "services",
            column: Some("conversation_tools"),
        },
        Requirement {
            table: "services",
            column: Some("work_config"),
        },
        Requirement {
            table: "connections",
            column: Some("singleton_key"),
        },
        Requirement {
            table: "service_action_authorizations",
            column: Some("wake_due_at"),
        },
    ],
    // Historic rows can survive on an already canonical schema. DbAdmin tests
    // the data postcondition first, before permitting the mandatory dataset.
    predicate: |_| true,
    apply: |db, _| Box::pin(transfer(db)),
    postcondition: |db, _| Box::pin(complete(db)),
};

pub(super) const MERGE_COEXIST_CONVERSATION: ModuleAction = ModuleAction {
    checksum: "chat-conversation-service-transfer-with-administration-v3",
    compatible_checksums: &["chat-conversation-service-transfer-v2"],
    apply: |db, _| Box::pin(async move {
        // The retiring Administration Service can still carry Chat policies.
        // Move them before the Conversation and Voice accounts are retired.
        services::prepare_administration(db).await?;
        services::move_legacy_conversation_policies(db).await?;
        transfer(db).await
    }),
    postcondition: |db, _| Box::pin(async move {
        Ok(services::administration_transferred(db).await? && complete(db).await?)
    }),
    ..MERGE_LEGACY_CONVERSATION
};

async fn transfer(db: &mut PgConnection) -> Result<(), DbAdminError> {
    voice::migrate_legacy_service(&mut *db).await?;
    sqlx::Executor::execute(&mut *db, include_str!("conversation_migration.sql")).await?;
    Ok(())
}

async fn complete(db: &mut PgConnection) -> Result<bool, DbAdminError> {
    // A role unable to inspect a protected table must fail, not see a false
    // absence. The action owns its transaction, so this setting is local.
    sqlx::query("SET LOCAL row_security=off")
        .execute(&mut *db)
        .await?;
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.services WHERE code IN ('conversation', 'voice'))",
    )
    .fetch_one(db)
    .await?)
}
