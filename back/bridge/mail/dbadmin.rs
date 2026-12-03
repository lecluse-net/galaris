//! Migrate historical Mail journal links without sending or reopening deliveries.

use std::collections::BTreeMap;

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_services::authorization_views::{PreparedLink, PreparedReader, authorization_orders};

const CAPABILITIES: &[&str] = &["mail_send", "mail_reply", "mail_forward"];

#[derive(Clone, Copy)]
enum Action {
    AgentSnapshots,
    PreparedAuthorizations,
}

impl NativeAction for Action {
    fn spec(&self) -> ActionSpec {
        match self {
            Self::AgentSnapshots => ActionSpec {
                key: "bridge.mail.backfill_outbound_agent_snapshots",
                phase: "after_expand",
                checksum: "agent-id-and-display-label-from-connection-v1",
                required: true,
                compatible_checksums: &[],
                requires_schema: &["mail_outbound_deliveries.agent_id", "mail_outbound_deliveries.agent_label", "connections", "agents"],
                when_any: &[Trigger::ColumnAdded("mail_outbound_deliveries.agent_id")],
            },
            Self::PreparedAuthorizations => ActionSpec {
                key: "bridge.mail.link_prepared_authorizations",
                phase: "after_expand",
                checksum: "prepared-mail-authorization-links-v1",
                required: true,
                compatible_checksums: &[],
                requires_schema: &["mail_outbound_deliveries.authorization_id", "mail_outbound_deliveries.agent_id", "service_action_authorizations"],
                when_any: &[Trigger::ColumnAdded("mail_outbound_deliveries.authorization_id")],
            },
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        match self {
            Self::AgentSnapshots => query_scalar(
                "SELECT NOT EXISTS(SELECT 1 FROM public.mail_outbound_deliveries
                 WHERE connection_id IS NOT NULL AND agent_id IS NULL)",
            ).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "verify historical Mail agent snapshots", &error)),
            Self::PreparedAuthorizations => reconcile_prepared_links(tx, database, false).await,
        }
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        match self {
            Self::AgentSnapshots => {
                query(
                    "UPDATE public.mail_outbound_deliveries AS delivery
                     SET agent_id = coalesce(delivery.agent_id, connection.agent_id),
                         agent_label = coalesce(nullif(delivery.agent_label, ''),
                            btrim(concat_ws(' ', agent.first_name, agent.last_name)), ''),
                         updated_at = now()
                     FROM public.connections AS connection
                     JOIN public.agents AS agent ON agent.id = connection.agent_id
                     WHERE delivery.connection_id = connection.id
                       AND (delivery.agent_id IS NULL OR delivery.agent_label = '')",
                ).execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "copy historical Mail agent snapshots", &error))?;
            }
            Self::PreparedAuthorizations => {
                reconcile_prepared_links(tx, database, true).await?;
            }
        }
        Ok(())
    }
}

struct DeliveryOwner {
    agent_id: Option<i32>,
    connection_id: Option<i32>,
    authorization_id: Option<String>,
}

async fn reconcile_prepared_links(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, apply: bool,
) -> Result<bool, String> {
    let mut reader = PreparedReader::default();
    let mut cursor = None;
    loop {
        let page = reader.page(tx, database, CAPABILITIES, "delivery_id", cursor.as_deref()).await?;
        if !page.links.is_empty() {
            let keys: Vec<_> = page.links.iter().map(|link| link.resource_id.as_str()).collect();
            let lock = if apply { " FOR UPDATE" } else { "" };
            let sql = format!(
                "SELECT id::text, agent_id, connection_id, authorization_id::text
                 FROM public.mail_outbound_deliveries
                 WHERE id IN (SELECT unnest($1::text[])::uuid) ORDER BY id{lock}",
            );
            let rows = query(&sql).bind(&keys).fetch_all(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "read Mail delivery link owners", &error))?;
            let mut owners: BTreeMap<String, DeliveryOwner> = BTreeMap::new();
            let decode = |error| sql_diagnostic(database, "decode Mail delivery link owners", &error);
            for row in rows {
                owners.insert(row.try_get("id").map_err(decode)?, DeliveryOwner {
                    agent_id: row.try_get("agent_id").map_err(decode)?,
                    connection_id: row.try_get("connection_id").map_err(decode)?,
                    authorization_id: row.try_get("authorization_id").map_err(decode)?,
                });
            }
            let already_linked: Vec<_> = owners.values().filter_map(|owner| owner.authorization_id.as_deref()).collect();
            let current = authorization_orders(tx, database, &already_linked).await?;
            let mut changes: BTreeMap<&str, &PreparedLink> = BTreeMap::new();
            for link in &page.links {
                let Some(owner) = owners.get(&link.resource_id) else { continue; };
                if owner.agent_id != Some(link.agent_id) || owner.connection_id != link.connection_id {
                    continue;
                }
                let incumbent = changes.get(link.resource_id.as_str()).map(|previous| previous.created)
                    .or_else(|| owner.authorization_id.as_ref().and_then(|id| current.get(id).copied()));
                if incumbent.is_some_and(|created| created >= link.created) {
                    continue;
                }
                if !apply {
                    return Ok(false);
                }
                changes.insert(&link.resource_id, link);
            }
            if !changes.is_empty() {
                let deliveries: Vec<_> = changes.keys().copied().collect();
                let authorizations: Vec<_> = changes.values().map(|link| link.authorization_id.as_str()).collect();
                let approvers: Vec<_> = changes.values().map(|link| link.approver_user_id).collect();
                query(
                    "UPDATE public.mail_outbound_deliveries AS delivery
                     SET authorization_id = link.authorization_id::uuid,
                         approver_user_id = link.approver_user_id,
                         approval_required = true,
                         updated_at = now()
                     FROM unnest($1::text[], $2::text[], $3::integer[])
                         AS link(delivery_id, authorization_id, approver_user_id)
                     WHERE delivery.id = link.delivery_id::uuid",
                ).bind(&deliveries).bind(&authorizations).bind(&approvers)
                    .execute(&mut **tx).await
                    .map_err(|error| sql_diagnostic(database, "attach prepared authorization to historical Mail", &error))?;
            }
        }
        let Some(next) = page.next_cursor else { return Ok(true); };
        cursor = Some(next);
    }
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("bridge.mail", Action::AgentSnapshots)?;
    catalogue.register("bridge.mail", Action::PreparedAuthorizations)
}
