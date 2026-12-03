//! Preserve Service protocols and credential authority across additive migrations.

use std::collections::BTreeSet;

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use serde_json::Value;

const OAUTH: &str = "app.services.explicit_mcp_oauth";
const CAPABILITIES: &str = "app.tools.capability_selections";

// Inspect the existence of an MCP grant, not its contents. Calendar grants or
// pending authorizations are never evidence for changing the Service mode.
const OAUTH_EVIDENCE: &str = "
    SELECT s.id, s.mcp_config FROM public.services s
    WHERE s.mcp_config->>'type' IN ('http', 'sse')
      AND EXISTS (
          SELECT 1 FROM public.connections c
          JOIN public.connection_oauth o ON o.connection_id = c.id
          WHERE c.service_id = s.id AND o.\"grant\" IS NOT NULL
      )";

fn oauth_sources(lock: bool) -> String {
    let lock = if lock { " ORDER BY s.id FOR UPDATE OF s" } else { "" };
    format!(
        "WITH remote AS MATERIALIZED ({OAUTH_EVIDENCE}{lock}), legacy AS (
            SELECT id, mcp_config FROM remote
            WHERE (mcp_config->>'auth_mode_explicit')::boolean IS NOT TRUE
              AND mcp_config#>>'{{auth,type}}' IS DISTINCT FROM 'oauth'
        )",
    )
}

async fn migrate_oauth(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<(), String> {
    let sql = oauth_sources(true);
    let malformed: bool = query_scalar(&format!("{sql}
        SELECT EXISTS(SELECT 1 FROM legacy
        WHERE jsonb_typeof(mcp_config->'auth') <> 'object'
          AND mcp_config->'auth' NOT IN ('null', 'false', '0', '\"\"', '[]'))"))
        .fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "validate historical MCP authentication modes", &error))?;
    if malformed {
        return Err("unsupported historical MCP authentication shape; configuration preserved".into());
    }
    query(&format!("{sql}
        UPDATE public.services s SET mcp_config = jsonb_set(legacy.mcp_config, '{{auth}}',
            CASE WHEN jsonb_typeof(legacy.mcp_config->'auth') = 'object'
                THEN legacy.mcp_config->'auth' ELSE '{{}}'::jsonb END || '{{\"type\":\"oauth\"}}'::jsonb
            ) || '{{\"auth_mode_explicit\":true}}'::jsonb,
            updated_at = clock_timestamp()
        FROM legacy WHERE s.id = legacy.id"))
        .execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "restore historical MCP OAuth selection", &error))?;
    Ok(())
}

const CONFIGURATIONS: &str = "
    SELECT id, capabilities::text AS selections,
        jsonb_typeof(mcp_config) AS mcp_shape, (mcp_config->'type')::text AS mcp_protocol,
        jsonb_typeof(file_share_config) AS file_shape, (file_share_config->'service')::text AS file_protocol,
        jsonb_typeof(messenger_config) AS messenger_shape, (messenger_config->'service')::text AS messenger_protocol,
        coalesce(rest_config <> 'null'::jsonb, false) AS has_api,
        coalesce(listener_config <> 'null'::jsonb, false) AS has_listener,
        coalesce(mail_config <> 'null'::jsonb, false) AS has_mail,
        coalesce(calendar_config <> 'null'::jsonb, false) AS has_calendar
    FROM public.services WHERE ($1::integer IS NULL OR id > $1)
    ORDER BY id LIMIT 200";

fn protocol(shape: Option<&str>, protocol: Option<&str>) -> Result<Option<String>, &'static str> {
    match shape {
        None | Some("null") => return Ok(None),
        Some("object") => (),
        _ => return Err("unsupported historical Service configuration shape"),
    }
    let Some(protocol) = protocol else { return Ok(None); };
    match serde_json::from_str(protocol).map_err(|_| "invalid historical Service protocol value")? {
        Value::String(value) => Ok((!value.is_empty()).then_some(value)),
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Number(number) if number.as_f64() == Some(0.0) => Ok(None),
        Value::Array(values) if values.is_empty() => Ok(None),
        Value::Object(object) if object.is_empty() => Ok(None),
        _ => Err("unsupported historical Service protocol value"),
    }
}

async fn reconcile_capabilities(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, apply: bool,
) -> Result<bool, String> {
    let statements = if apply {
        format!("{CONFIGURATIONS} FOR NO KEY UPDATE")
    } else {
        CONFIGURATIONS.into()
    };
    let decode = |e| sql_diagnostic(database, "decode historical Service selections", &e);
    let mut after = None::<i32>;
    loop {
        let rows = query(&statements).bind(after).fetch_all(&mut **tx).await
            .map_err(|e| sql_diagnostic(database, "read historical Service selections", &e))?;
        if rows.is_empty() {
            return Ok(true);
        }
        for row in rows {
            let id: i32 = row.try_get("id").map_err(decode)?;
            let raw: Option<String> = row.try_get("selections").map_err(decode)?;
            let missing = matches!(raw.as_deref(), None | Some("null"));
            let mut stored: Vec<String> = serde_json::from_str(if missing { "[]" } else { raw.as_deref().unwrap_or("[]") })
                .map_err(|_| format!("invalid historical selections for Service {id}"))?;
            let old_len = stored.len();
            let read = |shape, kind| -> Result<Option<String>, String> {
                protocol(row.try_get(shape).map_err(decode)?, row.try_get(kind).map_err(decode)?)
                    .map_err(|e| format!("{e} for Service {id}"))
            };
            let configured = |flag, kind: &str| -> Result<Option<String>, String> {
                row.try_get::<bool, _>(flag).map(|enabled| enabled.then(|| kind.to_owned())).map_err(decode)
            };
            // Explicit and extension selections own their respective capability
            // slots. A retry of the additive backfill fills only missing slots.
            let mut occupied: BTreeSet<String> = stored.iter()
                .map(|selection| selection.rsplit('.').next().unwrap_or("").into()).collect();
            for (capability, kind) in [
                ("mcp", read("mcp_shape", "mcp_protocol")?),
                ("api", configured("has_api", "rest")?),
                ("file_share", read("file_shape", "file_protocol")?),
                ("messenger", read("messenger_shape", "messenger_protocol")?),
                ("listener", configured("has_listener", "webhook")?),
                ("mail", configured("has_mail", "imap_smtp")?),
                ("calendar", configured("has_calendar", "caldav")?),
            ] {
                if let Some(kind) = kind && occupied.insert(capability.into()) {
                    stored.push(format!("{kind}.{capability}"));
                }
            }
            if missing || old_len != stored.len() {
                if !apply {
                    return Ok(false);
                }
                let values = serde_json::to_string(&stored).map_err(|_| "encode Service capability selections")?;
                query("UPDATE public.services SET capabilities = $2::text::jsonb, updated_at = clock_timestamp() WHERE id = $1")
                    .bind(id).bind(values).execute(&mut **tx).await
                    .map_err(|e| sql_diagnostic(database, "fill historical Service capability selections", &e))?;
            }
            after = Some(id);
        }
    }
}

#[derive(Clone, Copy)]
enum Action { OAuth, Capabilities }

impl NativeAction for Action {
    fn spec(&self) -> ActionSpec {
        match self {
            Self::OAuth => ActionSpec {
                key: OAUTH, phase: "after_expand", checksum: "preserve-existing-mcp-grants",
                compatible_checksums: &[], required: true,
                requires_schema: &["services.mcp_config", "connections.service_id", "connection_oauth.grant"],
                when_any: &[Trigger::Always],
            },
            Self::Capabilities => ActionSpec {
                key: CAPABILITIES, phase: "after_dataset", checksum: "fill-unoccupied-service-capabilities-v2",
                compatible_checksums: &["protocol-dot-capability-from-existing-settings-v1"], required: true,
                requires_schema: &["services.capabilities", "services.mcp_config", "services.rest_config",
                    "services.file_share_config", "services.messenger_config", "services.listener_config",
                    "services.mail_config", "services.calendar_config"],
                when_any: &[Trigger::ColumnAdded("services.capabilities")],
            },
        }
    }

    fn can_resume_on_current_schema(&self) -> bool { matches!(self, Self::OAuth) }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        match self {
            Self::OAuth => query_scalar(&format!("{} SELECT NOT EXISTS(SELECT 1 FROM legacy)", oauth_sources(false)))
                .fetch_one(&mut **tx).await
                .map_err(|e| sql_diagnostic(database, "verify historical MCP OAuth mode", &e)),
            Self::Capabilities => reconcile_capabilities(tx, database, false).await,
        }
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        match self {
            Self::OAuth => migrate_oauth(tx, database).await,
            Self::Capabilities => reconcile_capabilities(tx, database, true).await.map(|_| ()),
        }
    }
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.services.capabilities", Action::OAuth)?;
    catalogue.register("app.services.capabilities", Action::Capabilities)
}
