//! Prepare the installation's one-time assistant without a Python runtime.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;

use galaris_database::{Connection, Error, PgConnection, Row, query, query_scalar};
use serde::Deserialize;

const INSTALLATION_MARKER: &str = "galaris.agent_id";
const PORTRAIT: &[u8] = include_bytes!("assets/galaris-avatar.jpg");
const JOB_DESCRIPTION: &str = concat!(
    "<p>Help the user understand, configure and administer Galaris. ",
    "Consult the Galaris documentation for product behavior and configuration, ",
    "and use the available administration tools to carry out their requests.</p>",
);
const ENABLED_SKILLS: &[&str] = &["galaris-lab", "galaris-knowledge", "galaris-plugin-development"];
const PERSONAL_SERVICES: &[&str] = &["calendar", "contact", "document", "goal", "process", "task"];

#[derive(Deserialize)]
struct Seed {
    connected_services: Vec<String>,
    legacy_services: Vec<String>,
    messenger_availability: BTreeMap<String, String>,
    tools: BTreeMap<String, Vec<String>>,
}

static SEED: LazyLock<Result<Seed, serde_json::Error>> =
    LazyLock::new(|| serde_json::from_str(include_str!("default_seed.json")));

/// A domain-owned, transactional creation projection supplied by composition.
/// The function must not commit, or dispatch external effects.
pub type Initializer = for<'a> fn(
    &'a mut PgConnection,
    i32,
) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// Shared by DbAdmin and the post-commit account observer. The caller does
/// not choose the manager: the proposal belongs to the first live admin.
pub async fn ensure_initial_assistant(
    connection: &mut PgConnection,
    initialize: Initializer,
) -> Result<(), String> {
    let catalogue = SEED.as_ref().map_err(|_| "invalid bundled assistant catalogue")?;
    let mut tx = connection.begin().await.map_err(|e| database_error("begin initial assistant", &e))?;
    let result = seed(&mut tx, catalogue, initialize).await;
    match result {
        Ok(()) => tx.commit().await.map_err(|e| database_error("commit initial assistant", &e)),
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", database_error("rollback initial assistant", &error))),
        },
    }
}

async fn installed(connection: &mut PgConnection) -> Result<bool, String> {
    query_scalar("SELECT EXISTS (SELECT 1 FROM public.params WHERE name=$1 AND value <> '')")
        .bind(INSTALLATION_MARKER)
        .fetch_one(connection)
        .await
        .map_err(|e| database_error("read installation assistant marker", &e))
}

async fn seed(
    connection: &mut PgConnection,
    catalogue: &Seed,
    initialize: Initializer,
) -> Result<(), String> {
    // An archived or renamed proposal is still an installation marker. Never
    // re-grant the seed's defaults on public signup, notices or process replay.
    if installed(connection).await? {
        return Ok(());
    }
    // Shared with the Python account observer during the runtime transition.
    statement(connection, "serialize initial assistant", "SELECT pg_advisory_xact_lock(719362840125)").await?;
    if installed(connection).await? {
        return Ok(());
    }
    let legacy: bool = query_scalar("SELECT EXISTS (SELECT 1 FROM public.services WHERE code=ANY($1))")
        .bind(&catalogue.legacy_services)
        .fetch_one(&mut *connection)
        .await
        .map_err(|e| database_error("inspect legacy assistant permissions", &e))?;
    if legacy {
        // The retiring service still owns its historical grants.
        return Ok(());
    }
    // User activation and sharing writers acquire this barrier before
    // locking a user row. Preserve that order before the manager read lock.
    statement(connection, "lock assistant sharing projection",
        "SELECT pg_advisory_xact_lock(1195656264, 0)").await?;
    let manager: Option<i32> = query_scalar(
        "SELECT u.id FROM public.users u
         JOIN public.assignments assignment ON assignment.user_id = u.id
         JOIN public.roles role ON role.id = assignment.role_id
         WHERE u.is_active AND assignment.deleted_at IS NULL AND role.code = 'admin'
         ORDER BY u.id LIMIT 1 FOR SHARE OF u, assignment, role",
    )
    .fetch_optional(&mut *connection)
    .await
    .map_err(|e| database_error("resolve initial assistant manager", &e))?;
    let title: Option<i32> = query_scalar("SELECT id FROM public.titles ORDER BY id LIMIT 1 FOR SHARE")
        .fetch_optional(&mut *connection)
        .await
        .map_err(|e| database_error("resolve initial assistant title", &e))?;
    let (Some(manager), Some(title)) = (manager, title) else {
        return Ok(());
    };

    // Keep retired codes reserved and use the schema's ordinary identity.
    let codes: BTreeSet<String> = query_scalar("SELECT code FROM public.agents WHERE code LIKE 'galaris%'")
        .fetch_all(&mut *connection)
        .await
        .map_err(|e| database_error("identify available assistant code", &e))?
        .into_iter().collect();
    let mut code = "galaris".to_owned();
    for suffix in 2.. {
        if !codes.contains(&code) {
            break;
        }
        code = format!("galaris-{suffix}");
    }
    let agent: i32 = query_scalar(
        "INSERT INTO public.agents
           (user_id,title_id,code,first_name,last_name,avatar,agent_driver,job_title,job_description)
         VALUES ($1,$2,$3,'Galaris','',$4,'internal','Galaris assistant',$5) RETURNING id",
    ).bind(manager).bind(title).bind(code).bind(PORTRAIT).bind(JOB_DESCRIPTION)
        .fetch_one(&mut *connection).await
        .map_err(|e| database_error("write initial assistant", &e))?;
    query("INSERT INTO public.params(name,value) VALUES ($1,$2)
        ON CONFLICT(name) DO UPDATE SET value=excluded.value")
        .bind(INSTALLATION_MARKER).bind(agent.to_string()).execute(&mut *connection).await
        .map_err(|e| database_error("record installation assistant marker", &e))?;
    grant_connections(connection, agent, catalogue).await?;
    query(
        "WITH available AS (
           SELECT id, code FROM public.skills WHERE deleted_at IS NULL AND owner_agent_id IS NULL ORDER BY id FOR UPDATE
         )
         INSERT INTO public.agent_skills(agent_id,skill_id,active)
         SELECT $1,id,CASE WHEN code = ANY($2) THEN true END FROM available
         ON CONFLICT (agent_id,skill_id) DO NOTHING",
    ).bind(agent).bind(ENABLED_SKILLS).execute(&mut *connection).await
        .map_err(|e| database_error("assign initial assistant skills", &e))?;
    initialize(connection, agent).await
}

async fn grant_connections(
    connection: &mut PgConnection,
    agent: i32,
    catalogue: &Seed,
) -> Result<(), String> {
    let configured: Option<String> = query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='MESSENGER_ENABLED_CHANNELS'",
    ).fetch_optional(&mut *connection).await
        .map_err(|e| database_error("read assistant messenger preferences", &e))?.flatten();
    let channels = match configured {
        Some(value) => serde_json::from_str::<Vec<String>>(&value)
            .map_err(|_| "invalid configured messenger channels for initial assistant")?,
        None => vec!["internal".to_owned()],
    };
    let ids: Vec<i32> = query_scalar("SELECT id FROM public.services WHERE code = ANY($1) ORDER BY id")
        .bind(&catalogue.connected_services).fetch_all(&mut *connection).await
        .map_err(|e| database_error("list initial assistant services", &e))?;
    for service in ids {
        // The Service administration writer acquires these exact locks before
        // local function or scope changes and before deleting a configuration.
        query("SELECT pg_advisory_xact_lock(147, $1)")
            .bind(service).execute(&mut *connection).await
            .map_err(|e| database_error("lock initial assistant service", &e))?;
        let Some(row) = query(
            "SELECT code, coalesce(rest_config <> 'null'::jsonb, false) AS rest,
                    coalesce(mail_config <> 'null'::jsonb, false) AS mail,
                    coalesce(calendar_config <> 'null'::jsonb, false) AS calendar,
                    messenger_config->>'service' AS messenger,
                    (connection_schema->'params') ? 'services.management_scope' AS managed,
                    (connection_schema->'params'->'services.management_scope'->'options')
                         @> '[{\"value\":\"all\"}]'::jsonb AS all_scope
             FROM public.services WHERE id=$1 FOR UPDATE",
        ).bind(service).fetch_optional(&mut *connection).await
            .map_err(|e| database_error("read locked initial assistant service", &e))? else {
            continue;
        };
        let code: &str = row.try_get("code").map_err(decode_service)?;
        if catalogue.connected_services.binary_search_by(|name| name.as_str().cmp(code)).is_err() {
            continue;
        }
        let connection_id: i32 = query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active) VALUES ($1,$2,true) RETURNING id",
        ).bind(agent).bind(service).fetch_one(&mut *connection).await
            .map_err(|e| database_error("write initial assistant connection", &e))?;
        if !PERSONAL_SERVICES.contains(&code) && row.try_get::<Option<bool>, _>("managed").map_err(decode_service)? == Some(true) {
            if row.try_get::<Option<bool>, _>("all_scope").map_err(decode_service)? != Some(true) {
                return Err("initial assistant management scope is not supported by the Service configuration".into());
            }
            parameter(connection, connection_id, "services.management_scope", "all").await?;
        }
        if code == "chat" {
            parameter(connection, connection_id, "voice.auto_answer", "true").await?;
        }
        let mut families = BTreeSet::new();
        if !matches!(code, "messenger" | "mail" | "calendar" | "rest") {
            families.insert(code);
        }
        if code == "calendar" || row.try_get::<bool, _>("calendar").map_err(decode_service)? {
            families.insert("calendar");
        }
        for family in ["rest", "mail"] {
            if row.try_get::<bool, _>(family).map_err(decode_service)? {
                families.insert(family);
            }
        }
        if let Some(kind) = row.try_get::<Option<&str>, _>("messenger").map_err(decode_service)?
            && let Some(availability) = catalogue.messenger_availability.get(kind)
            && (availability == "tool" || channels.iter().any(|enabled| enabled == kind))
        {
            families.insert("messenger");
        }
        let functions: Vec<&str> = families.iter()
            .filter_map(|family| catalogue.tools.get(*family))
            .flatten().map(String::as_str)
            .collect::<BTreeSet<_>>()
            .into_iter().collect();
        query(
            "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state,capability_kind)
             SELECT $1,name,true,'enabled','tool' FROM unnest($2::text[]) names(name)",
        ).bind(connection_id).bind(&functions).execute(&mut *connection).await
            .map_err(|e| database_error("assign initial assistant functions", &e))?;
    }
    Ok(())
}

async fn parameter(connection: &mut PgConnection, id: i32, name: &str, value: &str) -> Result<(), String> {
    query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES ($1,$2,$3)")
        .bind(id).bind(name).bind(value).execute(connection).await
        .map(|_| ()).map_err(|e| database_error("write initial assistant connection parameter", &e))
}

async fn statement(connection: &mut PgConnection, stage: &str, sql: &str) -> Result<(), String> {
    query(sql).execute(connection).await.map(|_| ()).map_err(|e| database_error(stage, &e))
}

fn decode_service(error: Error) -> String {
    database_error("decode initial assistant service", &error)
}

fn database_error(stage: &str, error: &Error) -> String {
    if let Some(pg) = error.as_database_error() {
        format!("{stage}: SQLSTATE {}", pg.code().as_deref().unwrap_or("unknown"))
    } else {
        // Do not log bound profile/connection data or an infrastructure DSN.
        format!("{stage}: PostgreSQL operation failed")
    }
}
