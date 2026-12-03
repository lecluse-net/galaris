//! Read the human Agent catalogue without granting an Agent operation.

#[path = "management_catalogue.rs"]
pub mod management_catalogue;

use galaris_database::{Error, PgConnection, PgRow, Row, query};
use serde::Serialize;

pub const READ_PRIVILEGES: &[&str] = &["AGENT_ACCESS", "AGENT_EDIT"];
pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 500;

// Reuse the Agent dialogue predicate in the catalogue, detail and portraits.
// Each statement aliases the subject as `agent` and binds the caller to $1.
macro_rules! shared_team {
    () => {
        "EXISTS (
           SELECT FROM public.agent_teams AS membership
           JOIN public.agent_groups AS team ON team.id = membership.team_id AND team.deleted_at IS NULL
           JOIN public.team_users AS human ON human.team_id = team.id AND human.user_id = $1
           WHERE membership.agent_id = agent.id
         )"
    };
}

pub struct Page {
    skip: i64,
    limit: i64,
    driver: Option<String>,
}

impl Page {
    pub fn new(skip: i64, limit: i64, driver: Option<String>) -> Option<Self> {
        (skip >= 0 && (1..=MAX_LIMIT).contains(&limit)).then_some(Self { skip, limit, driver })
    }
}

#[derive(Serialize)]
pub struct CatalogueEntry {
    #[serde(flatten)]
    presentation: Presentation,
    /// Omit the entire management projection for a team-only viewer, rather
    /// than allowing its existence (or partial contents) to leak as nulls.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    management: Option<Management>,
}

#[derive(Serialize)]
struct Presentation {
    id: i32,
    agent_id: i32,
    title_id: i32,
    code: String,
    first_name: String,
    last_name: String,
    personality: Option<String>,
    job_description: Option<String>,
    job_title: Option<String>,
    team_ids: Vec<i32>,
    content_profile: &'static str,
    content_profile_version: u8,
    title: Title,
    has_avatar: bool,
    updated_at: Option<String>,
    is_owner: bool,
    resource_uri: String,
    avatar_uri: Option<String>,
}

#[derive(Serialize)]
struct Title {
    id: i32,
    label: String,
    gender: String,
    agent_id: Option<i32>,
}

#[derive(Serialize)]
struct Management {
    agent_driver: String,
    profile_id: Option<i32>,
    fallback_profile_id: Option<i32>,
    voice: Option<String>,
    task_harness_id: Option<String>,
    user_id: i32,
    user: Manager,
    memory_item_id: Option<String>,
    profile: Option<ModelProfile>,
    fallback_profile: Option<ModelProfile>,
}

#[derive(Serialize)]
struct Manager {
    agent_id: Option<i32>,
    id: i32,
    email: String,
    display_name: Option<String>,
    is_current_user: bool,
}

#[derive(Serialize)]
struct ModelProfile {
    id: i32,
    label: String,
}

/// Called with the verified caller's live role codes from the catalogue's snapshot.
pub async fn list(
    connection: &mut PgConnection,
    user_id: i32,
    live_codes: &[String],
    page: Page,
) -> Result<Vec<CatalogueEntry>, Error> {
    load(connection, user_id, live_codes, page, None).await
}

/// A retired, missing, or out-of-scope Agent has the same result. Detail and
/// catalogue share the live management grant and team-only projection.
pub async fn find(
    connection: &mut PgConnection,
    user_id: i32,
    live_codes: &[String],
    agent_id: i32,
) -> Result<Option<CatalogueEntry>, Error> {
    Ok(load(connection, user_id, live_codes, Page { skip: 0, limit: 1, driver: None }, Some(agent_id)).await?.pop())
}

async fn load(
    connection: &mut PgConnection,
    user_id: i32,
    live_codes: &[String],
    page: Page,
    agent_id: Option<i32>,
) -> Result<Vec<CatalogueEntry>, Error> {
    let global_manager = has_code(live_codes, "AGENT_MANAGE_ALL");
    // Compile separate fixed statements. A detail read retains its primary-key
    // predicate even if PostgreSQL switches to a generic cached plan.
    macro_rules! browse_sql {
        ($id:literal) => { concat!(
        "WITH page AS MATERIALIZED (
           SELECT agent.id, ($2 OR agent.user_id = $1) AS managed
           FROM public.agents AS agent
           WHERE agent.deleted_at IS NULL ", $id, "
             AND ($3::text IS NULL OR agent.agent_driver = $3)
             AND ($2 OR agent.user_id = $1 OR ($3::text IS NULL AND ", shared_team!(), "))
           ORDER BY lower(agent.first_name) COLLATE \"und-x-icu\", lower(agent.last_name) COLLATE \"und-x-icu\", agent.id
           OFFSET $4 LIMIT $5
         )
         SELECT agent.id, agent.title_id, agent.code, agent.first_name, agent.last_name,
           agent.personality, agent.job_description, agent.job_title, page.managed,
           (agent.user_id = $1) AS is_owner, (agent.avatar IS NOT NULL) AS has_avatar,
           to_char(agent.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS updated_at,
           title.label AS title_label, title.gender::text AS title_gender,
           ARRAY(SELECT membership.team_id FROM public.agent_teams AS membership
                 JOIN public.agent_groups AS team ON team.id = membership.team_id AND team.deleted_at IS NULL
                 WHERE membership.agent_id = agent.id ORDER BY membership.team_id) AS team_ids,
           CASE WHEN page.managed THEN agent.user_id END AS user_id,
           manager.email AS manager_email, manager.display_name AS manager_display_name,
           CASE WHEN page.managed THEN agent.agent_driver END AS agent_driver,
           CASE WHEN page.managed THEN agent.voice END AS voice,
           CASE WHEN page.managed THEN agent.task_harness_id::text END AS task_harness_id,
           CASE WHEN page.managed THEN agent.memory_item_id::text END AS memory_item_id,
           CASE WHEN page.managed THEN agent.profile_id END AS profile_id,
           CASE WHEN page.managed THEN agent.fallback_profile_id END AS fallback_profile_id,
           profile.label AS profile_label, fallback.label AS fallback_profile_label
         FROM page JOIN public.agents AS agent ON agent.id = page.id
         JOIN public.titles AS title ON title.id = agent.title_id
         LEFT JOIN public.users AS manager ON page.managed AND manager.id = agent.user_id
         LEFT JOIN public.llm_profiles AS profile ON page.managed AND profile.id = agent.profile_id
         LEFT JOIN public.llm_profiles AS fallback ON page.managed AND fallback.id = agent.fallback_profile_id
         ORDER BY lower(agent.first_name) COLLATE \"und-x-icu\", lower(agent.last_name) COLLATE \"und-x-icu\", agent.id"
        ) };
    }
    let sql = if agent_id.is_some() { browse_sql!("AND agent.id = $6") } else { browse_sql!("") };
    let read = query(sql).bind(user_id).bind(global_manager).bind(page.driver).bind(page.skip).bind(page.limit);
    let read = if let Some(id) = agent_id { read.bind(id) } else { read };
    let rows = read.fetch_all(connection).await?;
    rows.iter().map(entry).collect()
}

fn has_code(codes: &[String], required: &str) -> bool {
    codes.iter().any(|code| code == required)
}

pub enum Portrait {
    Present { bytes: Vec<u8>, media_type: &'static str },
    AgentNotFound,
    AvatarNotFound,
}

/// Portraits are display metadata. `TEAM_ACCESS` can read from the whole
/// portrait catalogue without granting an Agent administration operation.
pub async fn portrait(
    connection: &mut PgConnection,
    user_id: i32,
    live_codes: &[String],
    agent_id: i64,
) -> Result<Portrait, Error> {
    read_portrait(connection, user_id, agent_id, has_code(live_codes, "TEAM_ACCESS"),
        has_code(live_codes, "AGENT_MANAGE_ALL")).await
}

/// A Chat portrait is scoped to the live dialogue relationship. Access to
/// the Team portrait catalogue alone does not grant this relationship.
pub async fn dialogue_portrait(
    connection: &mut PgConnection,
    user_id: i32,
    live_codes: &[String],
    agent_id: i64,
) -> Result<Portrait, Error> {
    read_portrait(connection, user_id, agent_id, false, has_code(live_codes, "AGENT_MANAGE_ALL")).await
}

async fn read_portrait(
    connection: &mut PgConnection,
    user_id: i32,
    agent_id: i64,
    team_catalogue: bool,
    global_manager: bool,
) -> Result<Portrait, Error> {
    let absent = if team_catalogue { Portrait::AvatarNotFound } else { Portrait::AgentNotFound };
    let Ok(agent_id) = i32::try_from(agent_id) else { return Ok(absent) };
    let result: Option<Option<Vec<u8>>> = galaris_database::query_scalar(concat!(
        "SELECT agent.avatar FROM public.agents AS agent
         WHERE agent.id = $2 AND agent.deleted_at IS NULL
           AND ($3 OR $4 OR agent.user_id = $1 OR ", shared_team!(), ")",
    ))
    .bind(user_id)
    .bind(agent_id)
    .bind(team_catalogue)
    .bind(global_manager)
    .fetch_optional(connection)
    .await?;
    Ok(match result {
        Some(Some(bytes)) => {
            let media_type = if bytes.starts_with(b"\x89PNG") {
                "image/png"
            } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
                "image/gif"
            } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
                "image/webp"
            } else {
                "image/jpeg"
            };
            Portrait::Present { bytes, media_type }
        }
        Some(None) => Portrait::AvatarNotFound,
        None => absent,
    })
}

fn entry(row: &PgRow) -> Result<CatalogueEntry, Error> {
    let id = row.try_get("id")?;
    let title_id = row.try_get("title_id")?;
    let has_avatar: bool = row.try_get("has_avatar")?;
    let updated_at: Option<String> = row.try_get("updated_at")?;
    let presentation = Presentation {
        id,
        agent_id: id,
        title_id,
        code: row.try_get("code")?,
        first_name: row.try_get("first_name")?,
        last_name: row.try_get("last_name")?,
        personality: row.try_get("personality")?,
        job_description: row.try_get("job_description")?,
        job_title: row.try_get("job_title")?,
        team_ids: row.try_get("team_ids")?,
        content_profile: "rich-text",
        content_profile_version: 1,
        title: Title { id: title_id, label: row.try_get("title_label")?, gender: row.try_get("title_gender")?, agent_id: None },
        has_avatar,
        updated_at: updated_at.map(|timestamp| timestamp.strip_suffix(".000000Z")
            .map(|seconds| format!("{seconds}Z")).unwrap_or(timestamp)),
        is_owner: row.try_get("is_owner")?,
        resource_uri: format!("galaris://agent/{id}"),
        avatar_uri: has_avatar.then(|| format!("galaris://agent/{id}/avatar")),
    };
    let management = if row.try_get::<bool, _>("managed")? {
        let user_id = row.try_get("user_id")?;
        let profile_id: Option<i32> = row.try_get("profile_id")?;
        let fallback_id: Option<i32> = row.try_get("fallback_profile_id")?;
        let profile_label: Option<String> = row.try_get("profile_label")?;
        let fallback_label: Option<String> = row.try_get("fallback_profile_label")?;
        let driver: String = row.try_get("agent_driver")?;
        Some(Management {
            agent_driver: if driver.is_empty() { "internal".to_owned() } else { driver },
            profile_id,
            fallback_profile_id: fallback_id,
            voice: normalize_voice(row.try_get("voice")?)?,
            task_harness_id: row.try_get("task_harness_id")?,
            user_id,
            user: Manager {
                agent_id: None, id: user_id, email: row.try_get("manager_email")?,
                display_name: row.try_get("manager_display_name")?, is_current_user: false,
            },
            memory_item_id: row.try_get("memory_item_id")?,
            profile: profile_id.zip(profile_label).map(|(id, label)| ModelProfile { id, label }),
            fallback_profile: fallback_id.zip(fallback_label).map(|(id, label)| ModelProfile { id, label }),
        })
    } else {
        None
    };
    Ok(CatalogueEntry { presentation, management })
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(|character: char| character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character))
}

pub(super) fn normalize_voice(raw: Option<&str>) -> Result<Option<String>, Error> {
    let raw = trimmed(raw.unwrap_or_default());
    if raw.is_empty() { return Ok(None); }
    let invalid = || Error::Protocol("Agent has an invalid stored voice selection".into());
    let Some((kind, value)) = raw.split_once(':') else { return Err(invalid()) };
    let (identifier, voice) = match kind {
        "tts" => (value, None),
        "realtime" => {
            let Some((id, voice)) = value.split_once(':') else { return Err(invalid()) };
            (id, Some(voice))
        }
        _ => return Err(invalid()),
    };
    let id = identifier.trim_start_matches('0');
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) { return Err(invalid()); }
    if let Some(voice) = voice {
        let mut bytes = Vec::with_capacity(voice.len());
        let mut encoded = voice.as_bytes().iter().copied().peekable();
        while let Some(byte) = encoded.next() {
            if byte == b'%' {
                let mut next = encoded.clone();
                if let Some(high) = next.next().and_then(|byte| char::from(byte).to_digit(16))
                    && let Some(low) = next.next().and_then(|byte| char::from(byte).to_digit(16))
                {
                    bytes.push((16 * high + low) as u8);
                    encoded = next;
                    continue;
                }
            }
            bytes.push(byte);
        }
        let decoded = String::from_utf8_lossy(&bytes);
        let decoded = trimmed(&decoded);
        if decoded.is_empty() { return Err(invalid()); }
        let mut output = format!("{kind}:{id}:");
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        for byte in decoded.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                output.push(char::from(byte));
            } else {
                output.push('%');
                output.push(char::from(HEX[usize::from(byte >> 4)]));
                output.push(char::from(HEX[usize::from(byte & 15)]));
            }
        }
        if output.len() > 512 { return Err(invalid()); }
        Ok(Some(output))
    } else {
        Ok(Some(format!("{kind}:{id}")))
    }
}
