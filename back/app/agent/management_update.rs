//! Save a managed Agent's profile where no external runtime has been provisioned.

use std::{future::Future, pin::Pin};

use galaris_database::{
    Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_editorial::{Profile, normalize_html};
use serde_json::{Map, Value};

use crate::{
    browse,
    creation::{self, Actor, Invalid},
    defaults::Initializer,
};

pub struct Draft {
    profile_fields: Map<String, Value>,
    manager: Option<i64>,
    driver: Option<Option<String>>,
    code: Option<Option<String>>,
    teams: bool,
}

/// A domain-owned access projection composed by the application, using
/// the same transaction as the manager and authority generation change.
pub type ManagerProjection =
    for<'a, 'db> fn(
        &'a mut Transaction<'db, Postgres>,
        &'a Settings,
        i32,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// Harnesses owns the proof that a locked Agent only has a pending preference.
pub type PendingHarnessPreference =
    for<'a> fn(
        &'a mut PgConnection,
        i32,
    ) -> Pin<Box<dyn Future<Output = Result<bool, Error>> + Send + 'a>>;

pub enum Rejection {
    Invalid(&'static str),
    MissingProfile(i64),
    InvalidVoiceResource(String),
    NotManaged,
    NotFound,
    ManagerScope,
    ManagerBusy,
    OtherDriver,
    DriverChange,
    Teams,
    Database(Error),
    Projection(String),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

fn invalid(field: Option<&'static str>, kind: &'static str, msg: impl Into<String>) -> Invalid {
    let mut loc = vec!["body"];
    loc.extend(field);
    Invalid {
        loc,
        kind,
        msg: msg.into(),
    }
}

fn invalid_value(field: Option<&'static str>, msg: impl Into<String>) -> Invalid {
    invalid(field, "value_error", format!("Value error, {}", msg.into()))
}

fn text<'a>(value: &'a Value, field: &'static str) -> Result<Option<&'a str>, Invalid> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_str()
        .map(Some)
        .ok_or_else(|| invalid(Some(field), "string_type", "Input should be a valid string"))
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
        return Err(invalid(
            Some(field),
            "int_parsing",
            "Input should be a valid integer, unable to parse string as an integer",
        ));
    }
    if let Some(value) = value.as_f64() {
        if value.fract() == 0.0 && value >= i64::MIN as f64 && value < -(i64::MIN as f64) {
            return Ok(value as i64);
        }
        return Err(invalid(
            Some(field),
            "int_from_float",
            "Input should be a valid integer, got a number with a fractional part",
        ));
    }
    Err(invalid(
        Some(field),
        "int_type",
        "Input should be a valid integer",
    ))
}

impl Draft {
    pub fn parse(body: &Value) -> Result<Self, Invalid> {
        let object = body.as_object().ok_or_else(|| {
            invalid(
                None,
                "model_attributes_type",
                "Input should be a valid dictionary or object to extract fields from",
            )
        })?;
        if object.contains_key("group_id") {
            return Err(invalid_value(
                None,
                "group_id has been removed; use team_ids",
            ));
        }
        if object.contains_key("yolo") || object.contains_key("authorization_version") {
            return Err(invalid_value(
                None,
                "Agent approval settings cannot be changed through the Agent API",
            ));
        }
        let manager = object
            .get("user_id")
            .map(|value| {
                if value.is_null() {
                    Err(invalid_value(Some("user_id"), "user_id cannot be null"))
                } else {
                    integer(value, "user_id")
                }
            })
            .transpose()?;
        let driver = object
            .get("agent_driver")
            .map(|value| {
                text(value, "agent_driver")
                    .map(|value| value.map(|value| value.trim().to_lowercase()))
            })
            .transpose()?;
        let code = object
            .get("code")
            .map(|value| {
                text(value, "code").map(|value| value.map(|value| value.trim().to_owned()))
            })
            .transpose()?;
        if let Some(value) = object.get("team_ids") {
            let ids = value.as_array().ok_or_else(|| {
                invalid(
                    Some("team_ids"),
                    "list_type",
                    "Input should be a valid list",
                )
            })?;
            for id in ids {
                integer(id, "team_ids")?;
            }
        }
        let mut profile_fields = Map::new();
        for field in ["title_id", "profile_id", "fallback_profile_id"] {
            if let Some(value) = object.get(field) {
                let parsed = if value.is_null() {
                    Value::Null
                } else {
                    integer(value, field)?.into()
                };
                profile_fields.insert(field.into(), parsed);
            }
        }
        if let Some(value) = object.get("first_name") {
            let name = text(value, "first_name")?
                .ok_or_else(|| invalid_value(Some("first_name"), "first_name cannot be null"))?;
            if name.is_empty() {
                return Err(invalid(
                    Some("first_name"),
                    "string_too_short",
                    "String should have at least 1 character",
                ));
            }
            if name.trim().is_empty() {
                return Err(invalid(
                    Some("first_name"),
                    "string_pattern_mismatch",
                    "String should match pattern '\\S'",
                ));
            }
            profile_fields.insert("first_name".into(), name.into());
        }
        if let Some(value) = object.get("last_name") {
            profile_fields.insert(
                "last_name".into(),
                text(value, "last_name")?.unwrap_or_default().into(),
            );
        }
        for field in ["job_title", "personality", "job_description"] {
            if let Some(value) = object.get(field) {
                let value = text(value, field)?.filter(|value| !value.is_empty());
                let parsed = match value {
                    Some(value) if field != "job_title" => {
                        normalize_html(value, Profile::RichText, true)
                            .map_err(|error| invalid_value(Some(field), error.to_string()))?
                            .into()
                    }
                    Some(value) => value.into(),
                    None => Value::Null,
                };
                profile_fields.insert(field.into(), parsed);
            }
        }
        if let Some(value) = object.get("voice") {
            let voice = text(value, "voice")?;
            let normalized = browse::normalize_voice(voice).map_err(|_| {
                let raw = voice.unwrap_or_default().trim();
                invalid_value(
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
            if normalized.as_ref().is_some_and(|voice| voice.len() > 512) {
                return Err(invalid(
                    Some("voice"),
                    "string_too_long",
                    "String should have at most 512 characters",
                ));
            }
            profile_fields.insert(
                "voice".into(),
                normalized.map_or(Value::Null, Value::String),
            );
        }
        Ok(Self {
            profile_fields,
            manager,
            driver,
            code,
            teams: object.contains_key("team_ids"),
        })
    }

    /// The form can echo the unchanged manager. The ordinary sharing writers
    /// and legacy profile editor take this barrier before any human/Agent rows.
    pub async fn lock_sharing(&self, tx: &mut Transaction<'_, Postgres>) -> Result<(), Error> {
        if self.manager.is_some() || self.teams {
            query("SELECT pg_catalog.pg_advisory_xact_lock(1195656264,0)")
                .execute(&mut **tx)
                .await?;
            Ok(())
        } else {
            creation::lock_sharing(tx).await
        }
    }
}

pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    actor: Actor,
    id: i64,
    draft: Draft,
    project: Initializer,
    settings: &Settings,
    project_manager: ManagerProjection,
    pending_harness: PendingHarnessPreference,
) -> Result<browse::CatalogueEntry, Rejection> {
    let missing = || {
        if actor.global {
            Rejection::NotFound
        } else {
            Rejection::NotManaged
        }
    };
    let id = i32::try_from(id).map_err(|_| missing())?;
    // The HTTP entry has the exclusive sharing fence for explicit user_id
    // and the live actor grant. Acquire the prospective manager's row
    // before the Agent row, even when the form echoes an unchanged manager.
    // Do not probe a different account on behalf of a non-global editor.
    let active_candidate = match draft
        .manager
        .and_then(|candidate| i32::try_from(candidate).ok())
    {
        Some(candidate) if actor.global || candidate == actor.user => {
            query_scalar::<_, i32>(
                "SELECT id FROM public.users WHERE id=$1 AND is_active FOR SHARE",
            )
            .bind(candidate)
            .fetch_optional(&mut **tx)
            .await?
        }
        _ => None,
    };
    // The exclusive sharing fence serializes all real manager changes.
    // Do not wait on a Services claim holding the Agent and trying to lock
    // its approver, while we already hold the signed actor/candidate rows.
    // Ordinary profile edits and unchanged manager echoes retain V284's
    // blocking row lock, so disjoint assignments do not lose an edit.
    let transfer_intended = if let (true, Some(candidate)) = (actor.global, active_candidate) {
        query_scalar::<_, i32>(
            "SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .is_some_and(|manager| manager != candidate)
    } else {
        false
    };
    const MANAGED_AGENT: &str =
        "SELECT user_id,code,agent_driver,(task_harness_id IS NULL) AS without_catalogue
         FROM public.agents WHERE id=$1 AND deleted_at IS NULL AND (user_id=$2 OR $3)";
    let lock = if transfer_intended {
        " FOR NO KEY UPDATE NOWAIT"
    } else {
        " FOR UPDATE"
    };
    let statement = format!("{MANAGED_AGENT}{lock}");
    let current = query(&statement)
        .bind(id)
        .bind(actor.user)
        .bind(actor.global)
        .fetch_optional(&mut **tx)
        .await;
    let current = match current {
        Ok(Some(row)) => row,
        Ok(None) => return Err(missing()),
        Err(error)
            if transfer_intended
                && error
                    .as_database_error()
                    .and_then(|error| error.code())
                    .as_deref()
                    == Some("55P03") =>
        {
            return Err(Rejection::ManagerBusy);
        }
        Err(error) => return Err(error.into()),
    };
    let manager: i32 = current.try_get("user_id")?;
    if !actor.global && manager != actor.user {
        return Err(Rejection::NotManaged);
    }
    if draft
        .manager
        .is_some_and(|candidate| candidate != i64::from(actor.user))
        && !actor.global
    {
        return Err(Rejection::ManagerScope);
    }
    let driver: &str = current.try_get("agent_driver")?;
    if !current.try_get::<bool, _>("without_catalogue")? {
        return Err(Rejection::OtherDriver);
    }
    match driver {
        "internal" => {}
        "openai_messages" if pending_harness(tx, id).await? => {}
        _ => return Err(Rejection::OtherDriver),
    }
    if draft.teams {
        return Err(Rejection::Teams);
    }
    if let Some(code) = &draft.code {
        let code = code.as_deref().unwrap_or_default();
        if code.is_empty() {
            return Err(Rejection::Invalid("agent_api.errors.code_required"));
        }
        if code.chars().count() > 50 {
            return Err(Rejection::Invalid("agent_api.errors.code_too_long"));
        }
        if !code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(Rejection::Invalid("agent_api.errors.code_invalid"));
        }
        if code != current.try_get::<&str, _>("code")? {
            return Err(Rejection::Invalid("agent_api.errors.code_immutable"));
        }
    }
    if draft
        .driver
        .as_ref()
        .is_some_and(|requested| requested.as_deref().unwrap_or("internal") != driver)
    {
        return Err(Rejection::DriverChange);
    }
    let requested = match draft.manager {
        Some(_) => {
            active_candidate.ok_or(Rejection::Invalid("agent_api.errors.invalid_manager"))?
        }
        None => manager,
    };
    let transferred = requested != manager;
    // The form echoes the manager before saving the Harness choice. A real
    // transfer, which rotates scoped authority, remains an internal-only edit.
    if transferred && driver != "internal" {
        return Err(Rejection::OtherDriver);
    }
    validate_catalogue(tx, &draft.profile_fields).await?;
    if transferred {
        if !transfer_intended {
            return Err(Rejection::ManagerBusy);
        }
        transfer_manager(tx, id, actor.user, manager, requested).await?;
    }
    if !draft.profile_fields.is_empty() || draft.manager.is_some() || draft.driver.is_some() {
        update_fields(tx, id, actor.user, draft.profile_fields).await?;
    }
    if transferred {
        project_manager(tx, settings, id)
            .await
            .map_err(Rejection::Projection)?;
    }
    project(tx, id).await.map_err(Rejection::Projection)?;
    let codes = if actor.global {
        vec!["AGENT_MANAGE_ALL".to_owned()]
    } else {
        Vec::new()
    };
    browse::find(tx, actor.user, &codes, id)
        .await?
        .ok_or_else(|| {
            Error::Protocol("Updated Agent is outside its locked management projection".into())
                .into()
        })
}

async fn transfer_manager(
    tx: &mut PgConnection,
    agent: i32,
    actor: i32,
    previous: i32,
    next: i32,
) -> Result<(), Error> {
    let changed = query(
        "UPDATE public.agents SET user_id=$2,authorization_version=authorization_version+1,
                      updated_at=clock_timestamp(),updated_by=$4
         WHERE id=$1 AND user_id=$3 AND user_id<>$2 AND deleted_at IS NULL
           AND agent_driver='internal' AND task_harness_id IS NULL",
    )
    .bind(agent)
    .bind(next)
    .bind(previous)
    .bind(actor)
    .execute(tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(Error::Protocol(
            "Agent lost its exact manager change fence".into(),
        ));
    }
    Ok(())
}

async fn validate_catalogue(
    tx: &mut PgConnection,
    fields: &Map<String, Value>,
) -> Result<(), Rejection> {
    if let Some(title) = fields.get("title_id") {
        let missing = || Rejection::Invalid("agent_api.errors.invalid_title");
        if title.is_null() {
            return Err(Rejection::Invalid("agent_api.errors.update_conflict"));
        }
        let id = title
            .as_i64()
            .and_then(|id| i32::try_from(id).ok())
            .ok_or_else(missing)?;
        if query_scalar::<_, i32>("SELECT id FROM public.titles WHERE id=$1 FOR KEY SHARE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
        {
            return Err(missing());
        }
    }
    for name in ["profile_id", "fallback_profile_id"] {
        if let Some(profile) = fields.get(name).and_then(Value::as_i64) {
            let id = i32::try_from(profile).map_err(|_| Rejection::MissingProfile(profile))?;
            if query_scalar::<_, i32>(
                "SELECT id FROM public.llm_profiles WHERE id=$1 FOR KEY SHARE",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
            {
                return Err(Rejection::MissingProfile(profile));
            }
        }
    }
    if let Some(voice) = fields.get("voice").and_then(Value::as_str) {
        let mut parts = voice.split(':');
        let capability = if parts.next() == Some("tts") {
            "speech"
        } else {
            "realtime_conversation"
        };
        let model = parts.next().expect("validated voice");
        let missing = || {
            Rejection::InvalidVoiceResource(format!("voice: ressource IA introuvable ({model})"))
        };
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
    }
    Ok(())
}

async fn update_fields(
    tx: &mut PgConnection,
    agent: i32,
    actor: i32,
    fields: Map<String, Value>,
) -> Result<(), Error> {
    // Omitted fields derive from the row already locked by this transaction.
    // Only the explicit editable columns are assigned. HistoryMixin also
    // attributes an assignment of identical values to a different editor.
    // A code echo does not stage a write, and a same-editor no-op stays intact.
    query(
        "UPDATE public.agents a SET title_id=edits.title_id,first_name=edits.first_name,
             last_name=edits.last_name,personality=edits.personality,job_description=edits.job_description,
             job_title=edits.job_title,profile_id=edits.profile_id,fallback_profile_id=edits.fallback_profile_id,
             voice=edits.voice,updated_at=clock_timestamp(),updated_by=$3
         FROM (SELECT p.* FROM public.agents AS prior
               CROSS JOIN LATERAL jsonb_populate_record(prior,$2::text::jsonb) p
               WHERE prior.id=$1) edits
         WHERE a.id=$1 AND (a.updated_by IS DISTINCT FROM $3 OR
           ROW(a.title_id,a.first_name,a.last_name,a.personality,a.job_description,
                               a.job_title,a.profile_id,a.fallback_profile_id,a.voice)
           IS DISTINCT FROM ROW(edits.title_id,edits.first_name,edits.last_name,edits.personality,
                               edits.job_description,edits.job_title,edits.profile_id,edits.fallback_profile_id,edits.voice))",
    ).bind(agent).bind(Value::Object(fields).to_string()).bind(actor).execute(tx).await?;
    Ok(())
}
