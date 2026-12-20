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
pub(super) const CONNECTIONS: &[&str] = &[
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
    "project",
    "service",
    "skills",
    "topic",
    "work",
];

// Refresh only the exact former built-in copy. Operators can edit optional
// Service descriptions and those edits must survive synchronization.
const LEGACY_MULTIMEDIA_DESCRIPTION: &str = "## Purpose\n\nAnalyze and generate media, transcribe speech \
and extract PDF pages as images.\n\n## Capabilities\n\nTranscribe audio or video and retrieve available \
public YouTube captions. Generate or read images, convert PDF pages into images, analyze audio and video, \
or generate sound, music and video. Tools use authorized resource URIs and the configured specialist model when required.";

pub(super) async fn seed_missing_optional_services(
    db: &mut PgConnection,
    codes: Option<&[&str]>,
) -> Result<(), DbAdminError> {
    // Normal mandatory-Service synchronization owns the namespace lock and its
    // own definitions. Preserve existing optional identities and configuration.
    sqlx::query(
        "INSERT INTO public.services (code,label,description,capabilities,can_disable,connection_schema,global_params)
         SELECT code,label,description,capabilities,true,connection_schema,global_params
         FROM jsonb_to_recordset($1::text::jsonb) AS optional(
           code text,label text,description text,capabilities jsonb,connection_schema jsonb,global_params jsonb
         )
         WHERE ($2::text[] IS NULL OR optional.code = ANY($2))
         ON CONFLICT (code) DO UPDATE SET description=EXCLUDED.description
         WHERE services.code='multimedia' AND services.description=$3",
    )
    .bind(include_str!("assistant_optional_services.json"))
    .bind(codes)
    .bind(LEGACY_MULTIMEDIA_DESCRIPTION)
    .execute(&mut *db)
    .await?;
    if codes.is_none() {
        // Never attach existing agents to an unrelated, previously configured provider.
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.services WHERE code='project'
             AND (NOT can_disable OR capabilities <> '[]'::jsonb
                OR jsonb_strip_nulls(jsonb_build_object(
                    'mcp',mcp_config,'rest',rest_config,'files',file_share_config,
                    'messenger',messenger_config,'mail',mail_config,'calendar',calendar_config,
                    'listener',listener_config,'work',work_config)) <> '{}'::jsonb))",
        )
        .fetch_one(&mut *db)
        .await?
        {
            return Err(DbAdminError::Message(
                "A custom Service occupies the Project code",
            ));
        }
        sqlx::query(
            "INSERT INTO public.connections(service_id,agent_id,singleton_key,active)
             SELECT s.id,a.id,0,true FROM public.services s CROSS JOIN public.agents a
             WHERE s.code='project' AND a.deleted_at IS NULL
               AND NOT EXISTS(SELECT FROM public.connections c WHERE c.service_id=s.id AND c.agent_id=a.id)
             ON CONFLICT (service_id,agent_id,singleton_key) DO NOTHING",
        )
        .execute(db)
        .await?;
    }
    Ok(())
}

async fn legacy_pending(db: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.services WHERE code=ANY($1))")
        .bind(LEGACY_SERVICES)
        .fetch_one(db)
        .await
}

/// No supported historical Service may silently survive coexistence convergence.
pub(super) async fn verify_legacy_services_retired(
    db: &mut PgConnection,
) -> Result<(), DbAdminError> {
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

/// During coexistence discovery is incomplete if a family still contains
/// native tool names the Rust service cannot describe.
pub(super) fn family_covered(code:&str, tools:&[&super::native_capabilities::Tool])->bool {
    TOOLS.as_ref().is_ok_and(|families|families.get(code).is_some_and(|expected|
        expected.iter().all(|name|tools.iter().any(|t|t.name==name))))
}

/// Keep unported native tools reserved during coexistence. If the seed
/// cannot be parsed, no external namespace can be proven collision-free.
pub(super) fn reserved_native_name(name: &str) -> bool {
    TOOLS.as_ref().map_or(true, |families| {
        families.values().flatten().any(|entry| entry == name)
    })
}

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
    let channels = super::management_read::configured_channels(connection).await?;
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
                    && channels.iter().any(|entry| entry == kind))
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
