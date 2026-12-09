//! Install missing optional Service definitions and provision the initial assistant.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

const LEGACY_SERVICES: &[&str] = &[
    "agenda",
    "agent_admin",
    "audio",
    "conversation",
    "galaris_admin",
    "goal_management",
    "image",
    "platform_admin",
    "process_admin",
    "search",
    "service_admin",
    "skill_management",
    "tool_admin",
    "voice",
];
const CONNECTIONS: &[&str] = &[
    "agent",
    "browser",
    "calendar",
    "chat",
    "contact",
    "document",
    "file_sharing",
    "galaris",
    "goal",
    "lab",
    "memory",
    "multimedia",
    "process",
    "service",
    "skills",
    "topic",
    "work",
];

pub(super) async fn synchronize_optional_catalogue(
    db: &mut PgConnection,
) -> Result<(), DbAdminError> {
    if legacy_pending(db).await? {
        return Ok(());
    }
    seed_missing_optional_services(db, None).await
}

pub(super) async fn seed_missing_optional_services(
    db: &mut PgConnection,
    codes: Option<&[&str]>,
) -> Result<(), DbAdminError> {
    // Normal mandatory-Service synchronization owns the namespace lock and its
    // own definitions. Restore only missing optional identities here.
    sqlx::query(
        "INSERT INTO public.services (code,label,description,capabilities,can_disable,connection_schema,global_params)
         SELECT code,label,description,capabilities,true,connection_schema,global_params
         FROM jsonb_to_recordset($1::text::jsonb) AS optional(
           code text,label text,description text,capabilities jsonb,connection_schema jsonb,global_params jsonb
         )
         WHERE ($2::text[] IS NULL OR optional.code = ANY($2)) ON CONFLICT (code) DO NOTHING",
    )
    .bind(include_str!("assistant_optional_services.json"))
    .bind(codes)
    .execute(db)
    .await?;
    Ok(())
}

async fn legacy_pending(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.services WHERE code=ANY($1))")
        .bind(LEGACY_SERVICES)
        .fetch_one(db)
        .await
}

/// No supported historical Service may silently survive coexistence convergence.
pub(super) async fn verify_legacy_services_retired(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let pending = sqlx::query_scalar::<_, String>(
        "SELECT code FROM public.services WHERE code=ANY($1) ORDER BY code",
    )
    .bind(LEGACY_SERVICES)
    .fetch_all(db)
    .await?;
    if pending.is_empty() {
        return Ok(());
    }
    Err(DbAdminError::Plan(format!(
        "Cannot converge the Python-compatible Service catalogue: legacy Services remain: {}",
        pending.join(", ")
    )))
}
const OWN_SCOPE: &[&str] = &["calendar", "contact", "document", "goal", "process", "work"];
const CONFIGURED_MESSENGERS: &[&str] = &[
    "internal",
    "matrix",
    "nextcloud_talk",
    "one_bot",
    "telegram",
    "whatsapp",
];
type ToolFamilies = BTreeMap<String, Vec<String>>;
static TOOLS: LazyLock<Result<ToolFamilies, serde_json::Error>> =
    LazyLock::new(|| serde_json::from_str(include_str!("assistant_tools.json")));

pub(crate) async fn installation_assistant_ready(
    connection: &mut PgConnection,
) -> Result<bool, DbAdminError> {
    if legacy_pending(connection).await? {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM unnest($1::text[]) AS required(code)
                           WHERE NOT EXISTS(SELECT FROM public.services WHERE code = required.code))",
    )
    .bind(CONNECTIONS)
    .fetch_one(connection)
    .await?)
}

#[derive(sqlx::FromRow)]
struct Service {
    id: i32,
    code: String,
    rest: bool,
    mail: bool,
    calendar: bool,
    messenger: Option<String>,
    managed: bool,
    all_scope: bool,
}

pub(crate) async fn grant_installation_assistant_connections(
    connection: &mut PgConnection,
    agent: i32,
) -> Result<(), DbAdminError> {
    let tools = TOOLS.as_ref().map_err(|error| {
        DbAdminError::Plan(format!("Invalid bundled assistant tool families: {error}"))
    })?;
    let rows: Vec<Service> = sqlx::query_as(
        "SELECT id, code,
             COALESCE(rest_config <> 'null'::jsonb, false) AS rest,
             COALESCE(mail_config <> 'null'::jsonb, false) AS mail,
             COALESCE(calendar_config <> 'null'::jsonb, false) AS calendar,
             messenger_config->>'service' AS messenger,
             COALESCE((connection_schema->'params') ? 'services.management_scope', false) AS managed,
             COALESCE((connection_schema->'params'->'services.management_scope'->'options')
                 @> '[{\"value\":\"all\"}]'::jsonb, false) AS all_scope
         FROM public.services WHERE code = ANY($1) ORDER BY id",
    )
    .bind(CONNECTIONS)
    .fetch_all(&mut *connection)
    .await?;
    let channels: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name = 'MESSENGER_ENABLED_CHANNELS'",
    )
    .fetch_optional(&mut *connection)
    .await?
    .flatten();
    let channels = channels.as_deref().map_or_else(
        || vec![serde_json::Value::String("internal".into())],
        |value| serde_json::from_str::<Vec<serde_json::Value>>(value).unwrap_or_default(),
    );
    for service in rows {
        let code = service.code.as_str();
        let management = service.managed && !OWN_SCOPE.contains(&code);
        if management && !service.all_scope {
            return Err(DbAdminError::Plan(format!(
                "Service {code} does not expose the initial assistant management scope"
            )));
        }
        let mut families = BTreeSet::new();
        if !matches!(code, "calendar" | "rest" | "mail" | "messenger") {
            families.insert(code);
        }
        if code == "calendar" || service.calendar {
            families.insert("calendar");
        }
        if service.rest {
            families.insert("rest");
        }
        if service.mail {
            families.insert("mail");
        }
        if service.messenger.as_deref().is_some_and(|kind| {
            kind == "mail"
                || (CONFIGURED_MESSENGERS.contains(&kind)
                    && channels.iter().any(|entry| entry.as_str() == Some(kind)))
        }) {
            families.insert("messenger");
        }
        let mut functions: BTreeSet<&str> = families
            .into_iter()
            .filter_map(|family| tools.get(family))
            .flatten()
            .map(String::as_str)
            .collect();
        functions.extend(
            super::native_capabilities::for_service(code, service.calendar).map(|tool| tool.name),
        );
        let functions: Vec<_> = functions.into_iter().collect();
        crate::app::connection::grant_initial_connection(
            connection,
            agent,
            service.id,
            management,
            code == "chat",
            &functions,
        )
        .await?;
    }
    Ok(())
}
