//! Save and remove an initial preference without provisioning or retiring a runtime.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde_json::Value;

use crate::selection_read::{self, PROVIDERS, STATIC_BRIDGES, Selection};

// Written only on a fresh native choice. A runtime supervisor must invalidate
// this witness before any effect, as part of claiming its provisioning phase.
const PENDING_PREFERENCE: &str = r#"{"native_pending_preference":true}"#;

pub enum Rejection {
    Denied,
    AgentMissing,
    HarnessMissing,
    Disabled,
    Unsupported,
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

pub struct LockedAgent {
    id: i32,
    driver: String,
    has_catalogue: bool,
}

impl LockedAgent {
    pub fn id(&self) -> i32 {
        self.id
    }
}

/// Lock the scope and the FK target before querying the Task-owned blockers.
pub async fn lock_agent(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    id: i64,
) -> Result<LockedAgent, Rejection> {
    let missing = || {
        if global {
            Rejection::AgentMissing
        } else {
            Rejection::Denied
        }
    };
    let id = i32::try_from(id).map_err(|_| missing())?;
    let row = query(
        "SELECT agent_driver, task_harness_id IS NOT NULL AS has_catalogue
         FROM public.agents WHERE id=$1 AND (user_id=$2 OR $3) AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await?
    .ok_or_else(missing)?;
    Ok(LockedAgent {
        id,
        driver: row.try_get("agent_driver")?,
        has_catalogue: row.try_get("has_catalogue")?,
    })
}

pub async fn select(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    target: LockedAgent,
    harness: &str,
) -> Result<Value, Rejection> {
    let code: Option<String> = query_scalar(&format!(
        "{STATIC_BRIDGES}
         SELECT CASE
             WHEN EXISTS(SELECT FROM bridges WHERE id::text=$2 AND code='codex') THEN 'codex'
             WHEN EXISTS(SELECT FROM bridges WHERE id::text=$2) OR EXISTS(
                 SELECT FROM public.harnesses
                 WHERE id::text=$2 AND provider_code='openai_messages' AND deleted_at IS NULL
             ) THEN 'other'
         END"
    ))
    .bind(PROVIDERS)
    .bind(harness)
    .fetch_one(&mut *db)
    .await?;
    match code.as_deref() {
        None => return Err(Rejection::HarnessMissing),
        Some("codex") => {}
        Some(_) => return Err(Rejection::Unsupported),
    }

    // Keep an administrator's enabled/disabled decision fixed through commit.
    let policy: Option<String> =
        query_scalar("SELECT name FROM public.params WHERE name='harness.codex.enabled' FOR SHARE")
            .fetch_optional(&mut *db)
            .await?;
    if policy.is_none() {
        return Err(Rejection::Disabled);
    }
    let choice = query(&format!(
        "{STATIC_BRIDGES} SELECT code,driver_code,capabilities,enabled FROM bridges
         WHERE code='codex' AND id::text=$2"
    ))
    .bind(PROVIDERS)
    .bind(harness)
    .fetch_one(&mut *db)
    .await?;
    if !choice.try_get::<bool, _>("enabled")? {
        return Err(Rejection::Disabled);
    }
    let provider: String = choice.try_get("code")?;
    let driver: String = choice.try_get("driver_code")?;
    let capabilities: Value = choice.try_get("capabilities")?;
    let previous: Option<bool> = query_scalar(
        "SELECT (provider_code=$2 AND harness_id IS NULL AND
                 NOT coalesce((provider_metadata->'target_internal') NOT IN
                    ('false'::jsonb,'null'::jsonb,'0'::jsonb,'\"\"'::jsonb,'{}'::jsonb,'[]'::jsonb),false))
         FROM public.agent_harnesses WHERE agent_id=$1 FOR UPDATE",
    )
    .bind(target.id)
    .bind(&provider)
    .fetch_optional(&mut *db)
    .await?;
    match previous {
        Some(true) if target.driver == driver && !target.has_catalogue => {}
        None if target.driver == "internal" && !target.has_catalogue => {
            query(
                "INSERT INTO public.agent_harnesses
                    (id,agent_id,provider_code,lifecycle_status,capabilities,provider_metadata)
                 VALUES (gen_random_uuid(),$1,$2,'absent',$3,$4::text::jsonb)",
            )
            .bind(target.id)
            .bind(&provider)
            .bind(capabilities)
            .bind(PENDING_PREFERENCE)
            .execute(&mut *db)
            .await?;
            set_driver(db, target.id, &driver, user).await?;
        }
        _ => return Err(Rejection::Unsupported),
    }
    view(db, user, global, target.id).await
}

pub async fn return_to_internal(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    target: LockedAgent,
) -> Result<Value, Rejection> {
    if target.has_catalogue {
        return Err(Rejection::Unsupported);
    }
    if target.driver == "internal" {
        let assigned: bool =
            query_scalar("SELECT EXISTS(SELECT FROM public.agent_harnesses WHERE agent_id=$1)")
                .bind(target.id)
                .fetch_one(&mut *db)
                .await?;
        if assigned {
            return Err(Rejection::Unsupported);
        }
    } else if target.driver == "openai_messages" {
        if !lock_pending_codex(db, target.id).await? {
            return Err(Rejection::Unsupported);
        }
        let removed = query("DELETE FROM public.agent_harnesses WHERE agent_id=$1")
            .bind(target.id)
            .execute(&mut *db)
            .await?;
        if removed.rows_affected() != 1 {
            return Err(Rejection::Unsupported);
        }
        set_driver(db, target.id, "internal", user).await?;
    } else {
        return Err(Rejection::Unsupported);
    }
    view(db, user, global, target.id).await
}

/// Caller holds the live Agent row lock in the same transaction. An absent
/// historical row alone does not prove the manager never received an operation.
pub async fn lock_pending_codex(db: &mut PgConnection, agent: i32) -> Result<bool, Error> {
    let locked: Option<i32> = query_scalar(
        "SELECT agent_id FROM public.agent_harnesses
         WHERE agent_id=$1 AND provider_code='codex' AND harness_id IS NULL
           AND lifecycle_status='absent' AND revision=1 AND provider_metadata=$2::text::jsonb
           AND runtime_base_url IS NULL AND runtime_model IS NULL
           AND runtime_token_encrypted IS NULL AND last_error IS NULL
         FOR UPDATE",
    )
    .bind(agent)
    .bind(PENDING_PREFERENCE)
    .fetch_optional(db)
    .await?;
    Ok(locked.is_some())
}

async fn set_driver(
    db: &mut PgConnection,
    agent: i32,
    driver: &str,
    user: i32,
) -> Result<(), Error> {
    query(
        "UPDATE public.agents SET agent_driver=$2, task_harness_id=NULL,
                updated_at=transaction_timestamp(), updated_by=$3 WHERE id=$1",
    )
    .bind(agent)
    .bind(driver)
    .bind(user)
    .execute(db)
    .await?;
    Ok(())
}

async fn view(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    agent: i32,
) -> Result<Value, Rejection> {
    match selection_read::for_agent(db, user, global, i64::from(agent)).await? {
        Selection::Found(value) => Ok(value),
        _ => Err(Rejection::Unsupported),
    }
}
