//! PostgreSQL-owned identity repair for the historical Nextcloud journal.

use galaris_connection::directory;
use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query};
use galaris_dbadmin::native_data::{Catalogue, ReconcileContext, ReconcileEvent};
use galaris_params::ParameterEncryption;
use galaris_services::effective_parameters::{Resolution, global_match};
use serde_json::Value;

const GROUP: &str = "app.messenger";
const AGENT_IDENTITIES: &str = "app.messenger.agent_identities";
const PAGE_SIZE: i64 = 500;

pub fn register_actions(catalogue: &mut galaris_dbadmin::native_action::Catalogue) -> Result<(), String> {
    crate::admission_dbadmin::register(catalogue)
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        GROUP, AGENT_IDENTITIES, &["app.services.mandatory.connections"], true, reconcile,
    )
}

async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin").await?;
    let mut tx = connection.begin().await.map_err(|error| {
        diagnostic(database, "begin Messenger identity reconciliation", &error)
    })?;
    match apply(&mut tx, database, context.report).await {
        Ok(()) => tx.commit().await.map_err(|error| {
            diagnostic(database, "commit Messenger identity reconciliation", &error)
        }),
        Err(primary) => match tx.rollback().await {
            Ok(()) => Err(primary),
            Err(error) => Err(format!("{primary}\n{}", diagnostic(
                database, "rollback Messenger identity reconciliation", &error,
            ))),
        },
    }
}

async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    report: &mut dyn FnMut(ReconcileEvent) -> Result<(), String>,
) -> Result<(), String> {
    let mut cursor: Option<String> = None;
    let mut encryption: Option<ParameterEncryption> = None;
    loop {
        // Historical identities remain repairable without restoring deleted
        // accounts. Only the exact persisted Nextcloud service kind qualifies.
        let rows = query(
            "SELECT identity.id::text, identity.service_id, identity.agent_id, identity.external_id,
                    service.messenger_config
             FROM public.messenger_users AS identity
             JOIN public.services AS service ON service.id = identity.service_id
             WHERE service.messenger_config ->> 'service' = 'nextcloud_talk'
               AND ($1::text IS NULL OR identity.id > $1::text::uuid)
             ORDER BY identity.id LIMIT $2",
        ).bind(cursor.as_deref()).bind(PAGE_SIZE).fetch_all(&mut **tx).await.map_err(|error| {
            diagnostic(database, "read Messenger identity reconciliation page", &error)
        })?;
        if rows.is_empty() {
            return Ok(());
        }

        let mut identities = Vec::new();
        let mut previous = Vec::new();
        let mut next = Vec::new();
        for row in rows {
            let row_error = |error| diagnostic(database, "decode historical Messenger identity", &error);
            let id: String = row.try_get("id").map_err(row_error)?;
            let service: i32 = row.try_get("service_id").map_err(row_error)?;
            let current: Option<i32> = row.try_get("agent_id").map_err(row_error)?;
            let external: &str = row.try_get("external_id").map_err(row_error)?;
            let config: Value = row.try_get("messenger_config").map_err(row_error)?;
            let parameter = identity_parameter(&config)?;
            let desired = if external.is_empty() {
                None
            } else {
                if encryption.is_none() {
                    let master = std::env::var("ENCRYPTION_MASTER_KEY")
                        .map_err(|_| "missing deployment encryption key for Messenger DbAdmin")?;
                    encryption = Some(ParameterEncryption::new(&master)
                        .map_err(|_| "invalid deployment encryption key for Messenger DbAdmin")?);
                }
                let inherited = global_match(
                    tx, service, parameter, external, encryption.as_ref().map(ParameterEncryption::fernet),
                ).await.map_err(|error| diagnostic(database, "resolve Messenger account setting", &error))?;
                let Resolution::Known(inherited) = inherited else {
                    return Err("unsupported effective account parameter configuration for Messenger DbAdmin".into());
                };
                directory::unique_agent(tx, service, parameter, external, inherited).await
                    .map_err(|error| diagnostic(database, "resolve Messenger account owner", &error))?
            };
            if current != desired {
                identities.push(id.clone());
                previous.push(current);
                next.push(desired);
            }
            cursor = Some(id);
        }
        if !identities.is_empty() {
            // A cleared agent link keeps its historical AI classification, so
            // an unresolved/ambiguous account cannot become an authorized human.
            query(
                "UPDATE public.messenger_users AS identity
                 SET agent_id = repair.next_agent, is_ai = identity.is_ai OR repair.next_agent IS NOT NULL,
                     updated_at = pg_catalog.now()
                 FROM unnest($1::text[], $2::integer[], $3::integer[]) AS repair(id, old_agent, next_agent)
                 WHERE identity.id = repair.id::uuid
                   AND identity.agent_id IS NOT DISTINCT FROM repair.old_agent",
            ).bind(identities).bind(previous).bind(next).execute(&mut **tx).await.map_err(|error| {
                diagnostic(database, "repair Messenger identity links", &error)
            })?;
        }
        report(ReconcileEvent::Progress)?;
    }
}

fn identity_parameter(config: &Value) -> Result<&str, String> {
    // The Nextcloud bridge declares `login` as its account identity parameter.
    // An empty override leaves that exact parameter name in place.
    let Some(mapping) = config.get("param_map") else {
        return Ok("login");
    };
    let mapping = mapping.as_object().filter(|mapping| mapping.values().all(Value::is_string))
        .ok_or("invalid Nextcloud Messenger parameter mapping")?;
    Ok(mapping.get("login").and_then(Value::as_str).filter(|name| !name.is_empty()).unwrap_or("login"))
}

fn diagnostic(database: &Settings, stage: &str, error: &galaris_database::Error) -> String {
    format!("{stage}: {}", database.diagnostic(error))
}
