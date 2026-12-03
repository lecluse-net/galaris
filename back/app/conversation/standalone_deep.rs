//! Admission and Stop for the standalone, tool-free Deep slice.

#[path = "standalone_deep_worker.rs"]
mod worker;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use galaris_authorize::role_privileges::lock_effective_privilege;
use galaris_database::{Error, PgPool, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_llm::standalone_responses::deep as provider;
use galaris_messenger::standalone_room_write::{Target, has_pending_interaction};
use galaris_params::ParameterEncryption;
use galaris_services::conversation_catalog::{Empty, prove_empty};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

type Tx<'a> = Transaction<'a, Postgres>;

// The same versioned target reference excludes these rows from the hybrid
// Deep queue. It is never constructed by the historical harness resolver.
pub(crate) const TARGET_REF: &str = "embedded:internal:standalone-deep/v1";
const LEASE_SECONDS: i32 = 45;
const MAX_INPUT_BYTES: usize = 32 * 1024;

#[derive(Clone)]
pub struct Runtime(Arc<Inner>);

struct Inner {
    encryption: Option<Arc<ParameterEncryption>>,
    live: AtomicBool,
}

impl Runtime {
    pub fn new(encryption: Option<Arc<ParameterEncryption>>) -> Self {
        Self(Arc::new(Inner {
            encryption,
            live: AtomicBool::new(false),
        }))
    }

    pub fn configured(&self) -> bool {
        self.0.encryption.is_some()
    }

    pub fn available(&self) -> bool {
        self.0.live.load(Ordering::Acquire)
    }

    /// The HTTP router shares this exact instance. A configured process with
    /// no running worker must not enable Deep or accept a new submission.
    pub async fn run(
        &self,
        pool: PgPool,
        settings: Settings,
        stop: watch::Receiver<bool>,
    ) -> Result<(), String> {
        let Some(encryption) = self.0.encryption.as_deref() else {
            return Ok(());
        };
        if *stop.borrow() {
            return Ok(());
        }
        if self.0.live.swap(true, Ordering::AcqRel) {
            return Err("The standalone Deep worker was already started".into());
        }
        let _owned = Running(&self.0.live);
        worker::run(pool, settings, encryption, stop, &self.0.live).await
    }
}

struct Running<'a>(&'a AtomicBool);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Same start-of-input and Unicode whitespace grammar as legacy Deep.
/// The returned argument is raw except for the one delimiter (or CRLF).
pub fn command(text: &str) -> Option<&str> {
    let candidate = text.trim_start_matches(space);
    if !candidate.get(..5)?.eq_ignore_ascii_case("@deep") {
        return None;
    }
    let rest = &candidate[5..];
    if rest.is_empty() {
        return Some(rest);
    }
    if let Some(after) = rest.strip_prefix("\r\n") {
        return Some(after);
    }
    let delimiter = rest.chars().next()?;
    space(delimiter).then(|| &rest[delimiter.len_utf8()..])
}

fn space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub fn is_toggle(text: &str) -> bool {
    command(text).is_some_and(|suffix| suffix.trim_matches(space).is_empty())
}

pub async fn enabled(tx: &mut Tx<'_>, room: &str) -> Result<bool, Error> {
    Ok(
        query_scalar("SELECT enabled FROM public.deep_room_modes WHERE room_id=$1::text::uuid")
            .bind(room)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or(false),
    )
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
struct Selection {
    role: i32,
    profile: i32,
    model: i32,
    #[serde(default)]
    provider: provider::Provider,
}

impl Selection {
    fn snapshot(self) -> Value {
        let mut target = json!({
            "provider_code":"internal", "target_ref":TARGET_REF, "revision":"1",
            "transport":"embedded", "ready":true, "metadata":{
                "role":self.role, "profile":self.profile, "model":self.model,
            },
        });
        if self.provider != provider::Provider::OpenAi {
            target["metadata"]["provider"] = json!(self.provider.code());
            target["metadata"]["reasoning_effort"] = json!(self.provider.effort());
        }
        target
    }

    fn from_snapshot(target: &Value) -> Option<Self> {
        let selection: Self = serde_json::from_value(target["metadata"].clone()).ok()?;
        (target == &selection.snapshot()).then_some(selection)
    }
}

pub enum Admission {
    Ready(Plan),
    ModeChanged(bool),
    Unsupported,
    Busy,
}

pub struct Plan {
    room: String,
    agent: i32,
    requester: i32,
    toggle: bool,
    selection: Selection,
    session: Option<String>,
}

enum Site {
    Ready {
        selection: Selection,
        model: provider::Model,
        key: String,
    },
    Unsupported,
    Busy,
}

async fn site(
    tx: &mut Tx<'_>,
    target: &Target,
    role: i32,
    encryption: &ParameterEncryption,
    lock_model: bool,
) -> Result<Site, Error> {
    if !target.active
        || target.room_topic.is_some()
        || !lock_effective_privilege(tx, target.requester, Some(role), "CHAT_SEND").await?
        || has_pending_interaction(tx, target).await?
    {
        return Ok(Site::Unsupported);
    }
    // This first independent lane cannot replace a managed/foreign harness,
    // borrow a personal model, expose a skill or consume other queued effects.
    let profile = query_scalar::<_, i32>(
        "SELECT a.profile_id FROM public.agents a
          WHERE a.id=$1 AND a.user_id=$2 AND a.deleted_at IS NULL AND a.agent_driver='internal'
            AND a.profile_id IS NOT NULL AND a.fallback_profile_id IS NULL AND a.task_harness_id IS NULL
            AND NOT EXISTS (SELECT FROM public.agent_harnesses h WHERE h.agent_id=a.id)
            AND NOT EXISTS (
               SELECT FROM public.skills s
                LEFT JOIN public.agent_skills d ON d.skill_id=s.id AND d.agent_id=a.id
                LEFT JOIN public.agent_skill_categories c ON c.category_id=s.category_id AND c.agent_id=a.id
                WHERE (s.owner_agent_id IS NULL AND s.enabled AND coalesce(d.active,c.active,s.global_enabled))
                   OR (s.owner_agent_id=a.id AND d.active IS TRUE))
            AND NOT EXISTS (SELECT FROM public.conversation_rounds r WHERE r.room_id=$3::text::uuid
              AND r.status IN ('FROZEN','CLAIMED','RUNNING','WAITING_APPROVAL','PAUSED'))
          FOR SHARE OF a",
    )
    .bind(target.agent).bind(target.requester).bind(&target.room)
    .fetch_optional(&mut **tx).await?;
    let Some(profile) = profile else {
        return Ok(Site::Unsupported);
    };
    let flags: Vec<bool> = query_scalar(
        "SELECT coalesce(lower(btrim(value)) IN ('false','0'),false)
           FROM public.params WHERE name IN ('CONTACT_CAPTURE_ENABLED','MEMORY_CAPTURE_ENABLED','MEMORY_CONTEXT_ENABLED')
          ORDER BY name FOR SHARE",
    ).fetch_all(&mut **tx).await?;
    if flags.len() != 3 || flags.contains(&false) {
        return Ok(Site::Unsupported);
    }
    match prove_empty(tx, target.agent).await? {
        Empty::Busy => return Ok(Site::Busy),
        Empty::Unsupported => return Ok(Site::Unsupported),
        Empty::Proven => {}
    }
    let Some(model) = provider::model(tx, profile, lock_model).await? else {
        return Ok(Site::Unsupported);
    };
    if query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.llm_profiles p JOIN public.llm_profiles f
           ON f.is_default_fallback AND f.id<>p.id
          WHERE p.id=$1 AND f.text_standard_llm_id IS NOT NULL
            AND f.text_standard_llm_id IS DISTINCT FROM p.text_standard_llm_id)",
    )
    .bind(profile)
    .fetch_one(&mut **tx)
    .await?
    {
        return Ok(Site::Unsupported);
    }
    let Some(key) = encryption
        .decrypt_credential(model.encrypted_key())
        .ok()
        .filter(|key| provider::credential_is_usable(key))
    else {
        return Ok(Site::Unsupported);
    };
    Ok(Site::Ready {
        selection: Selection {
            role,
            profile,
            model: model.id(),
            provider: model.provider(),
        },
        model,
        key,
    })
}

/// Caller holds the exact native room lock. This does not write until the
/// canonical Messenger input is staged in the same transaction.
pub async fn prepare(
    tx: &mut Tx<'_>,
    runtime: &Runtime,
    target: &Target,
    role: Option<i32>,
    text: &str,
    expected: Option<bool>,
) -> Result<Admission, Error> {
    let current = enabled(tx, &target.room).await?;
    let raw = command(text);
    let toggle = is_toggle(text);
    if (toggle || raw.is_none()) && expected.is_some_and(|value| current != value) {
        return Ok(Admission::ModeChanged(current));
    }
    let (Some(role), Some(encryption)) = (role, runtime.0.encryption.as_deref()) else {
        return Ok(Admission::Unsupported);
    };
    if !runtime.available()
        || (toggle && current)
        || (!current && raw.is_none())
        || text.len() > MAX_INPUT_BYTES
    {
        return Ok(Admission::Unsupported);
    }
    let selection = match site(tx, target, role, encryption, true).await? {
        Site::Ready { selection, .. } => selection,
        Site::Unsupported => return Ok(Admission::Unsupported),
        Site::Busy => return Ok(Admission::Busy),
    };
    let existing = query(
        "SELECT id::text,agent_id,requester_user_id,driver_code,target,
                workspace_bound OR workspace_id IS NOT NULL OR native_session IS NOT NULL OR native_history IS NOT NULL
                  OR inference_credential IS NOT NULL OR control_credential IS NOT NULL AS incompatible
           FROM public.deep_sessions WHERE room_id=$1::text::uuid AND closed_at IS NULL FOR NO KEY UPDATE",
    ).bind(&target.room).fetch_optional(&mut **tx).await?;
    let session = if let Some(row) = existing {
        if row.try_get::<i32, _>("agent_id")? != target.agent
            || row.try_get::<i32, _>("requester_user_id")? != target.requester
            || row.try_get::<&str, _>("driver_code")? != "internal"
            || row.try_get::<bool, _>("incompatible")?
            || Selection::from_snapshot(&row.try_get("target")?) != Some(selection)
        {
            return Ok(Admission::Unsupported);
        }
        Some(row.try_get("id")?)
    } else {
        None
    };
    Ok(Admission::Ready(Plan {
        room: target.room.clone(),
        agent: target.agent,
        requester: target.requester,
        toggle,
        selection,
        session,
    }))
}

pub async fn admit(tx: &mut Tx<'_>, plan: Plan, message: &str) -> Result<(), Error> {
    let session: Option<String> = if plan.toggle {
        None
    } else if let Some(id) = plan.session {
        Some(id)
    } else {
        Some(query_scalar(
            "INSERT INTO public.deep_sessions (id,room_id,agent_id,requester_user_id,driver_code,target)
             VALUES (gen_random_uuid(),$1::text::uuid,$2,$3,'internal',$4) RETURNING id::text",
        ).bind(&plan.room).bind(plan.agent).bind(plan.requester).bind(plan.selection.snapshot())
            .fetch_one(&mut **tx).await?)
    };
    let inserted = query(
        "INSERT INTO public.deep_submissions (id,session_id,message_id,state,last_sequence)
         SELECT gen_random_uuid(),$1::text::uuid,m.id,$2,0 FROM public.messenger_messages m
          WHERE m.id=$3::text::uuid AND m.messenger_room_id=$4::text::uuid AND m.requester_user_id=$5
            AND m.platform='internal' AND m.direction='inbound' AND m.status='received'",
    )
    .bind(session).bind(if plan.toggle { "toggle" } else { "queued" })
    .bind(message).bind(&plan.room).bind(plan.requester)
    .execute(&mut **tx).await?.rows_affected();
    if inserted != 1 {
        return Err(Error::Protocol(
            "Canonical Chat input lost its standalone Deep identity".into(),
        ));
    }
    query(
        "INSERT INTO public.deep_room_modes (room_id,enabled) VALUES ($1::text::uuid,true)
         ON CONFLICT (room_id) DO UPDATE SET enabled=true WHERE NOT deep_room_modes.enabled",
    )
    .bind(&plan.room)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub enum Stop {
    Missing,
    Unsupported,
    Accepted,
}

/// Same submission lock as the worker's publication, not an instruction to
/// cancel a possibly unrelated provider request or historical harness.
pub async fn stop(tx: &mut Tx<'_>, target: &Target, submission: &str) -> Result<Stop, Error> {
    let row = query(
        "SELECT d.state,d.message_id::text AS input,s.target,s.agent_id,s.requester_user_id,
                d.encrypted_checkpoint IS NOT NULL AS checkpoint
           FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
          WHERE d.id=$1::text::uuid AND s.room_id=$2::text::uuid FOR UPDATE OF d",
    )
    .bind(submission)
    .bind(&target.room)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(Stop::Missing);
    };
    if row.try_get::<i32, _>("agent_id")? != target.agent
        || row.try_get::<i32, _>("requester_user_id")? != target.requester
    {
        return Ok(Stop::Missing);
    }
    if Selection::from_snapshot(&row.try_get("target")?).is_none()
        || row.try_get::<bool, _>("checkpoint")?
    {
        return Ok(Stop::Unsupported);
    }
    let changed = match row.try_get::<&str, _>("state")? {
        "queued" =>
            query("UPDATE public.deep_submissions SET state='cancelled' WHERE id=$1::text::uuid")
                .bind(submission)
                .execute(&mut **tx)
                .await?.rows_affected(),
        "running" =>
            query("UPDATE public.deep_submissions SET stop_requested=true WHERE id=$1::text::uuid AND NOT stop_requested")
                .bind(submission)
                .execute(&mut **tx)
                .await?.rows_affected(),
        "completed" | "cancelled" | "failed" | "interrupted" => 0,
        _ => return Ok(Stop::Unsupported),
    };
    if changed != 0 {
        crate::standalone_deep_events::state(tx, &target.room, submission, row.try_get("input")?)
            .await?;
    }
    Ok(Stop::Accepted)
}
