use sqlx::PgConnection;

use crate::core::dbadmin::{
    DbAdminError,
    module_actions::{ModuleAction, Phase, Requirement},
};

const OUTBOUND_DELIVERIES: &str = "mail_outbound_deliveries";

pub(super) const BACKFILL_OUTBOUND_AGENT_SNAPSHOTS: ModuleAction = ModuleAction {
    key: "bridge.mail.backfill_outbound_agent_snapshots",
    phase: Phase::AfterExpand,
    checksum: "agent-id-and-display-label-from-connection-v1",
    compatible_checksums: &[],
    required: true,
    once_per_checksum: false,
    contractions: &[],
    requires_schema: &[
        Requirement {
            table: OUTBOUND_DELIVERIES,
            column: Some("agent_id"),
        },
        Requirement {
            table: OUTBOUND_DELIVERIES,
            column: Some("agent_label"),
        },
        Requirement {
            table: OUTBOUND_DELIVERIES,
            column: Some("connection_id"),
        },
        Requirement {
            table: OUTBOUND_DELIVERIES,
            column: Some("updated_at"),
        },
        Requirement {
            table: "connections",
            column: None,
        },
        Requirement {
            table: "agents",
            column: None,
        },
    ],
    predicate: |delta| {
        !delta.table_added(OUTBOUND_DELIVERIES)
            && delta.column_added(OUTBOUND_DELIVERIES, "agent_id")
    },
    apply: |connection, _| Box::pin(backfill_agent_snapshots(connection)),
    postcondition: |connection, _| Box::pin(all_connected_deliveries_have_agents(connection)),
};

async fn backfill_agent_snapshots(connection: &mut PgConnection) -> Result<(), DbAdminError> {
    // The historical SQLAlchemy update also invokes the model's updated_at default.
    sqlx::query(
        "UPDATE public.mail_outbound_deliveries AS delivery
         SET agent_id = coalesce(delivery.agent_id, source.agent_id),
             agent_label = coalesce(nullif(delivery.agent_label, ''),
                                    btrim(concat_ws(' ', agent.first_name, agent.last_name)), ''),
             updated_at = now()
         FROM public.connections AS source
         LEFT JOIN public.agents AS agent ON agent.id = source.agent_id
         WHERE delivery.connection_id = source.id
           AND (delivery.agent_id IS NULL OR delivery.agent_label = '')",
    )
    .execute(connection)
    .await?;
    Ok(())
}

async fn all_connected_deliveries_have_agents(
    connection: &mut PgConnection,
) -> Result<bool, DbAdminError> {
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS (
            SELECT FROM public.mail_outbound_deliveries
            WHERE connection_id IS NOT NULL AND agent_id IS NULL
         )",
    )
    .fetch_one(connection)
    .await?)
}
