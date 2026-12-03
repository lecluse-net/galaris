//! The embedded internal Agent's identity and transactional initialization.

use galaris_database::{
    Connection, Error, PgConnection, Postgres, Row, Transaction, query, query_scalar,
};
use galaris_editorial::{Profile, normalize_html};
use serde::Serialize;
use serde_json::Value;

use crate::{browse, defaults::Initializer, driver_catalogue::DEFAULT_FOR_CREATION};

pub struct Actor {
    pub user: i32,
    pub global: bool,
}

pub struct Draft {
    title: i64,
    code: String,
    first: String,
    last: String,
    personality: Option<String>,
    job_description: Option<String>,
    job_title: Option<String>,
    driver: String,
    manager: Option<i64>,
    profile: Option<i64>,
    fallback: Option<i64>,
    voice: Option<String>,
    teams: bool,
}

#[derive(Serialize)]
pub struct Invalid {
    pub loc: Vec<&'static str>,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub msg: String,
}

impl Invalid {
    fn new(field: Option<&'static str>, kind: &'static str, msg: impl Into<String>) -> Self {
        let mut loc = vec!["body"];
        loc.extend(field);
        Self {
            loc,
            kind,
            msg: msg.into(),
        }
    }

    fn value(field: Option<&'static str>, message: impl Into<String>) -> Self {
        Self::new(
            field,
            "value_error",
            format!("Value error, {}", message.into()),
        )
    }
}

pub enum Rejection {
    Invalid(&'static str),
    MissingProfile(i64),
    InvalidVoiceResource(String),
    ManagerScope,
    Unsupported,
    Database(Error),
    Projection(String),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

impl Draft {
    pub fn parse(body: &Value) -> Result<Self, Invalid> {
        let object = body.as_object().ok_or_else(|| {
            Invalid::new(
                None,
                "model_attributes_type",
                "Input should be a valid dictionary or object to extract fields from",
            )
        })?;
        if object.contains_key("group_id") {
            return Err(Invalid::value(
                None,
                "group_id has been removed; use team_ids",
            ));
        }
        if object.contains_key("yolo") || object.contains_key("authorization_version") {
            return Err(Invalid::value(
                None,
                "Agent approval settings cannot be changed through the Agent API",
            ));
        }
        let optional_text = |field| match object.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value.as_str().map(Some).ok_or_else(|| {
                Invalid::new(Some(field), "string_type", "Input should be a valid string")
            }),
        };
        let required_text = |field| match object.get(field) {
            None => Err(Invalid::new(Some(field), "missing", "Field required")),
            _ => optional_text(field)?.ok_or_else(|| {
                Invalid::new(Some(field), "string_type", "Input should be a valid string")
            }),
        };
        let optional_id = |field| match object.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => integer(value, field).map(Some),
        };
        let title = match object.get("title_id") {
            None => return Err(Invalid::new(Some("title_id"), "missing", "Field required")),
            Some(value) => integer(value, "title_id")?,
        };
        let code = required_text("code")?.trim().to_owned();
        let first = required_text("first_name")?;
        if first.is_empty() {
            return Err(Invalid::new(
                Some("first_name"),
                "string_too_short",
                "String should have at least 1 character",
            ));
        }
        if first.trim().is_empty() {
            return Err(Invalid::new(
                Some("first_name"),
                "string_pattern_mismatch",
                "String should match pattern '\\S'",
            ));
        }
        let editorial = |field| {
            optional_text(field)?
                .filter(|value| !value.is_empty())
                .map(|value| {
                    normalize_html(value, Profile::RichText, true)
                        .map_err(|error| Invalid::value(Some(field), error.to_string()))
                })
                .transpose()
        };
        let teams = match object.get("team_ids") {
            Some(Value::Array(ids)) => {
                for id in ids {
                    integer(id, "team_ids")?;
                }
                !ids.is_empty()
            }
            Some(_) => {
                return Err(Invalid::new(
                    Some("team_ids"),
                    "list_type",
                    "Input should be a valid list",
                ));
            }
            None => false,
        };
        let voice = optional_text("voice")?;
        let voice = browse::normalize_voice(voice).map_err(|_| {
            let raw = voice.unwrap_or_default().trim();
            Invalid::value(
                Some("voice"),
                if raw.starts_with("tts:") {
                    "invalid TTS voice selection"
                } else if raw.starts_with("realtime:") {
                    "invalid realtime voice selection"
                } else {
                    "invalid voice selection"
                },
            )
        })?;
        if voice.as_ref().is_some_and(|voice| voice.len() > 512) {
            return Err(Invalid::new(
                Some("voice"),
                "string_too_long",
                "String should have at most 512 characters",
            ));
        }
        Ok(Self {
            title,
            code,
            first: first.to_owned(),
            last: optional_text("last_name")?.unwrap_or_default().to_owned(),
            personality: editorial("personality")?,
            job_description: editorial("job_description")?,
            job_title: optional_text("job_title")?
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            driver: optional_text("agent_driver")?
                .filter(|value| !value.is_empty())
                .unwrap_or(DEFAULT_FOR_CREATION)
                .trim()
                .to_lowercase(),
            manager: optional_id("user_id")?,
            profile: optional_id("profile_id")?,
            fallback: optional_id("fallback_profile_id")?,
            voice,
            teams,
        })
    }
}

fn integer(value: &Value, field: &'static str) -> Result<i64, Invalid> {
    if let Some(number) = value.as_i64() {
        return Ok(number);
    }
    if let Some(value) = value.as_bool() {
        return Ok(i64::from(value));
    }
    if let Some(raw) = value.as_str() {
        let value = raw.trim();
        let value = match value.split_once('.') {
            Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|byte| byte == b'0') => head,
            _ => value,
        };
        let bytes = value.as_bytes();
        if !bytes.iter().enumerate().any(|(index, byte)| {
            *byte == b'_'
                && (index == 0
                    || !bytes[index - 1].is_ascii_digit()
                    || !bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
        }) && let Ok(parsed) = value.replace('_', "").parse()
        {
            return Ok(parsed);
        }
        return Err(Invalid::new(
            Some(field),
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
        ));
    }
    if let Some(value) = value.as_f64() {
        if value.fract() == 0.0 && value >= i64::MIN as f64 && value < -(i64::MIN as f64) {
            return Ok(value as i64);
        }
        return Err(Invalid::new(
            Some(field),
            "int_from_float",
            "Input should be a valid integer, got a number with a fractional part",
        ));
    }
    Err(Invalid::new(
        Some(field),
        "int_type",
        "Input should be a valid integer",
    ))
}

/// Take before locking any human row, using the existing ACL mutation fence.
pub async fn lock_sharing(connection: &mut PgConnection) -> Result<(), Error> {
    query("SELECT pg_catalog.pg_advisory_xact_lock_shared(1195656264,0)")
        .execute(connection)
        .await?;
    Ok(())
}

pub struct Created {
    pub id: i32,
    pub presentation: browse::CatalogueEntry,
}

pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    actor: Actor,
    draft: Draft,
    initialize: Initializer,
) -> Result<Created, Rejection> {
    let manager = draft.manager.unwrap_or(i64::from(actor.user));
    if manager != i64::from(actor.user) && !actor.global {
        return Err(Rejection::ManagerScope);
    }
    let field = |key| Rejection::Invalid(key);
    if draft.code.is_empty() {
        return Err(field("agent_api.errors.code_required"));
    }
    if draft.code.chars().count() > 50 {
        return Err(field("agent_api.errors.code_too_long"));
    }
    if !draft
        .code
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(field("agent_api.errors.code_invalid"));
    }
    let manager = i32::try_from(manager).map_err(|_| field("agent_api.errors.invalid_manager"))?;
    if query_scalar::<_, i32>("SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE")
        .bind(manager)
        .fetch_optional(&mut **tx)
        .await?
        .is_none()
    {
        return Err(field("agent_api.errors.invalid_manager"));
    }
    // Explicitly selecting another driver is not a request for the standalone
    // default. Other Harnesses and initial team membership are not yet native.
    if draft.driver != DEFAULT_FOR_CREATION || draft.teams {
        return Err(Rejection::Unsupported);
    }
    let title = i32::try_from(draft.title).map_err(|_| field("agent_api.errors.invalid_title"))?;
    if query_scalar::<_, i32>("SELECT id FROM public.titles WHERE id=$1 FOR KEY SHARE")
        .bind(title)
        .fetch_optional(&mut **tx)
        .await?
        .is_none()
    {
        return Err(field("agent_api.errors.invalid_title"));
    }
    let profile = read_profile(tx, draft.profile).await?;
    let fallback = read_profile(tx, draft.fallback).await?;
    if let Some(voice) = &draft.voice {
        validate_voice(tx, voice).await?;
    }
    release_retired_code(tx, &draft.code, actor.user).await?;
    let inserted = query_scalar(
        "INSERT INTO public.agents
           (user_id,title_id,code,first_name,last_name,personality,job_description,job_title,
            agent_driver,profile_id,fallback_profile_id,voice,created_by)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,'internal',$9,$10,$11,$12)
         ON CONFLICT(code) DO NOTHING RETURNING id",
    )
    .bind(manager)
    .bind(title)
    .bind(draft.code)
    .bind(draft.first)
    .bind(draft.last)
    .bind(draft.personality)
    .bind(draft.job_description)
    .bind(draft.job_title)
    .bind(profile)
    .bind(fallback)
    .bind(draft.voice)
    .bind(actor.user)
    .fetch_optional(&mut **tx)
    .await?;
    let id: i32 = inserted.ok_or_else(|| field("agent_api.errors.code_already_used"))?;
    initialize(tx, id).await.map_err(Rejection::Projection)?;
    let codes = if actor.global {
        vec!["AGENT_MANAGE_ALL".to_owned()]
    } else {
        Vec::new()
    };
    let presentation = browse::find(tx, actor.user, &codes, id)
        .await?
        .ok_or_else(|| {
            Error::Protocol("New Agent is outside its exact management projection".into())
        })?;
    Ok(Created { id, presentation })
}

async fn read_profile(
    tx: &mut PgConnection,
    requested: Option<i64>,
) -> Result<Option<i32>, Rejection> {
    let Some(value) = requested else {
        return Ok(None);
    };
    let id = i32::try_from(value).map_err(|_| Rejection::MissingProfile(value))?;
    query_scalar("SELECT id FROM public.llm_profiles WHERE id=$1 FOR KEY SHARE")
        .bind(id)
        .fetch_optional(tx)
        .await?
        .map(Some)
        .ok_or(Rejection::MissingProfile(value))
}

async fn validate_voice(tx: &mut PgConnection, voice: &str) -> Result<(), Rejection> {
    let mut parts = voice.split(':');
    let capability = if parts.next() == Some("tts") {
        "speech"
    } else {
        "realtime_conversation"
    };
    let model = parts.next().expect("validated voice");
    let missing =
        || Rejection::InvalidVoiceResource(format!("voice: ressource IA introuvable ({model})"));
    let id = model.parse::<i32>().map_err(|_| missing())?;
    let Some(row) = query(
        "SELECT label,coalesce(service_capabilities @> jsonb_build_array($2::text),false) AS supported
           FROM public.llms WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    ).bind(id).bind(capability).fetch_optional(tx).await? else { return Err(missing()) };
    if !row.try_get::<bool, _>("supported")? {
        let label: &str = row.try_get("label")?;
        return Err(Rejection::InvalidVoiceResource(format!(
            "voice: la ressource '{label}' ne prend pas en charge {capability}"
        )));
    }
    Ok(())
}

fn code_conflict(error: &Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.constraint())
        == Some("ix_agents_code")
}

async fn release_retired_code(
    tx: &mut Transaction<'_, Postgres>,
    code: &str,
    actor: i32,
) -> Result<(), Rejection> {
    let found = query("SELECT id, deleted_at IS NOT NULL AS retired FROM public.agents WHERE code=$1 FOR NO KEY UPDATE")
        .bind(code).fetch_optional(&mut **tx).await?;
    let Some(found) = found else { return Ok(()) };
    if !found.try_get::<bool, _>("retired")? {
        return Err(Rejection::Invalid("agent_api.errors.code_already_used"));
    }
    let id: i32 = found.try_get("id")?;
    for attempt in 0..5 {
        let mut savepoint = (&mut **tx).begin().await?;
        let result = query(
            "UPDATE public.agents SET code=left(code,39) || '_' ||
                    left(replace(gen_random_uuid()::text,'-',''),10),
                    updated_by=$2,updated_at=clock_timestamp()
              WHERE id=$1 AND deleted_at IS NOT NULL",
        )
        .bind(id)
        .bind(actor)
        .execute(&mut *savepoint)
        .await;
        match result {
            Ok(_) => {
                savepoint.commit().await?;
                return Ok(());
            }
            Err(error) if code_conflict(&error) && attempt < 4 => savepoint.rollback().await?,
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!()
}
