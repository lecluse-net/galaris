//! Adopt separate Mail and Calendar protocols without replacing legacy Services.

use std::collections::BTreeSet;

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use serde_json::{Value, json};

use crate::protocol_catalogue::{catalogue, reconcile_protocol_params};

const KEY: &str = "app.tools.mail_calendar_protocols";
const LEGACY: &str = "
    (code = 'mail' AND (
        mail_config IS NULL OR mail_config = 'null' OR
        file_share_config->>'service' = 'mail' OR messenger_config->>'service' = 'mail'
    )) OR
    (code = 'calendar' AND can_disable AND (calendar_config IS NULL OR calendar_config = 'null'))";

struct ProtocolMigration;

impl NativeAction for ProtocolMigration {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: KEY,
            phase: "after_expand",
            checksum: "preserve-mail-calendar-settings-and-connection-identities-v2",
            compatible_checksums: &["preserve-legacy-tool-and-connection-identities-v1"],
            required: true,
            requires_schema: &["services.mail_config", "services.calendar_config", "services.connection_schema",
                "services.file_share_config", "services.messenger_config", "services.can_disable"],
            when_any: &[
                Trigger::ColumnAdded("services.mail_config"),
                Trigger::ColumnAdded("services.calendar_config"),
            ],
        }
    }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        query_scalar(&format!("SELECT NOT EXISTS(SELECT 1 FROM public.services WHERE {LEGACY})"))
            .fetch_one(&mut **tx).await
            .map_err(|e| sql_diagnostic(database, "verify historical Mail and Calendar providers", &e))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        let decode = |e| sql_diagnostic(database, "decode historical Mail or Calendar provider", &e);
        let rows = query(&format!("
            SELECT id, code, mail_config, calendar_config, connection_schema
            FROM public.services WHERE {LEGACY} ORDER BY id FOR NO KEY UPDATE"))
            .fetch_all(&mut **tx).await
            .map_err(|e| sql_diagnostic(database, "lock historical Mail and Calendar providers", &e))?;
        let source = catalogue()?;
        for row in rows {
            let id: i32 = row.try_get("id").map_err(decode)?;
            let mail_provider = row.try_get::<&str, _>("code").map_err(decode)? == "mail";
            let mut mail = row.try_get::<Option<Value>, _>("mail_config").map_err(decode)?.unwrap_or(Value::Null);
            let mut calendar = row.try_get::<Option<Value>, _>("calendar_config").map_err(decode)?.unwrap_or(Value::Null);
            let schema: Value = row.try_get("connection_schema").map_err(decode)?;
            if mail_provider && mail.is_null() {
                mail = json!({});
            }
            if !mail_provider && calendar.is_null() {
                calendar = json!({});
            }
            let schema = reconcile_protocol_params(source, &schema, &mail, &calendar, &BTreeSet::new())
                .map_err(|e| format!("{e} for Service {id}; historical configuration preserved"))?;
            query("
                UPDATE public.services SET
                    mail_config = CASE WHEN $2 AND (mail_config IS NULL OR mail_config = 'null') THEN '{}' ELSE mail_config END,
                    calendar_config = CASE WHEN NOT $2 AND (calendar_config IS NULL OR calendar_config = 'null') THEN '{}' ELSE calendar_config END,
                    file_share_config = CASE WHEN $2 AND file_share_config->>'service' = 'mail' THEN NULL ELSE file_share_config END,
                    messenger_config = CASE WHEN $2 AND messenger_config->>'service' = 'mail' THEN NULL ELSE messenger_config END,
                    connection_schema = $3, updated_at = clock_timestamp()
                WHERE id = $1")
                .bind(id).bind(mail_provider).bind(Value::Object(schema)).execute(&mut **tx).await
                .map_err(|e| sql_diagnostic(database, "adopt historical Mail or Calendar provider", &e))?;
        }
        Ok(())
    }
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.services.protocols", ProtocolMigration)
}
