//! One scheduler turn for private contact acquisition. The provider owns
//! model admission, budget and call accounting. Contact owns evidence checks,
//! candidate selection, lease checkpoints and the only path to a mutation.

mod decision;
mod detection;
mod queue;
pub(crate) mod source;

use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    comparison::{all, directory_fingerprint, fingerprint},
    coordinates::{self, Coordinates, PhoneNumber, PostalAddress},
    directory::Contact,
    discovery::{self, contact_keys},
    edits,
    keys::{Kind, Observation},
    phone_key::NativePhone,
};
use decision::{Action, Plan, Proposal};
pub(crate) use decision::{Owner, Status};
pub(crate) use queue::{Source, enqueue, next_due};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    Provider,
    Invalid,
    Storage,
    Budget,
    LostLease,
    Interrupted,
    Timeout,
}

impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}
impl From<serde_json::Error> for Failure {
    fn from(_: serde_json::Error) -> Self {
        Self::Invalid
    }
}
impl From<crate::core::http::ApiError> for Failure {
    fn from(_: crate::core::http::ApiError) -> Self {
        Self::Storage
    }
}

#[derive(sqlx::FromRow)]
pub(crate) struct Job {
    pub(crate) id: Uuid,
    pub(crate) agent_id: i32,
    pub(crate) source_kind: String,
    pub(crate) source_ref: String,
    pub(crate) token: Uuid,
    context: Value,
    coordinate: Value,
    prepared: Option<Value>,
}

impl Job {
    fn prompt(&self) -> Value {
        json!({"coordinate":self.coordinate,"conversation":self.context})
    }
}

pub(crate) trait Provider: Sync {
    fn budget_blocked(
        &self,
        db: &mut PgConnection,
        job: &Job,
    ) -> impl Future<Output = Result<bool, Failure>> + Send;
    fn owner(
        &self,
        job: &Job,
        instructions: &str,
        prompt: Value,
    ) -> impl Future<Output = Result<(Owner, f64), Failure>> + Send;
    fn decision(
        &self,
        job: &Job,
        instructions: &str,
        prompt: &Value,
        choices: &[String],
    ) -> impl Future<Output = Result<(String, Value, f64), Failure>> + Send;
}

fn known(contacts: &[Contact], info: &Observation, default: &str) -> Result<Option<Uuid>, Failure> {
    let key = info.key(&NativePhone).map_err(|_| Failure::Invalid)?;
    for item in contacts {
        if contact_keys(item, default)?.contains(&key) {
            return Ok(Some(item.memory_item_id));
        }
    }
    Ok(None)
}

async fn prepare(pool: &PgPool, job: &Job, provider: &impl Provider) -> Result<(), Failure> {
    let info: Observation = serde_json::from_value(job.coordinate.clone())?;
    let (contacts, default) = {
        let mut db = pool.acquire().await?;
        (
            all(&mut db, job.agent_id).await?,
            coordinates::default_country(&mut db).await?,
        )
    };
    if let Some(id) = known(&contacts, &info, default)? {
        return queue::checkpoint(pool, job, json!(Plan::known(id)), 0.).await;
    }
    let (mut owner, cost) = match &job.prepared {
        Some(value) if value["stage"] == "owner" => {
            (serde_json::from_value(value["owner"].clone())?, 0.)
        }
        Some(_) => return Ok(()),
        None => {
            provider
                .owner(job, decision::OWNER_INSTRUCTIONS, job.prompt())
                .await?
        }
    };
    owner.validate(&job.context, &info)?;
    queue::checkpoint(pool, job, json!({"stage":"owner","owner":owner}), cost).await?;
    let proposal = Proposal::new(job, &info, &owner, &contacts);
    let (choice, trace, cost) = provider
        .decision(
            job,
            decision::DECISION_INSTRUCTIONS,
            &proposal.prompt,
            &proposal.choices,
        )
        .await?;
    let plan = proposal.resolve(owner, &choice, trace)?;
    queue::checkpoint(pool, job, json!(plan), cost).await
}

async fn apply(pool: &PgPool, job: &Job) -> Result<(), Failure> {
    let mut tx = pool.begin().await?;
    edits::lock_directory(&mut tx, job.agent_id).await?;
    let value = sqlx::query_scalar::<_, Value>(
        "SELECT prepared FROM public.contact_discovery_jobs WHERE id=$1 AND status='running'
            AND lease_token=$2 AND lease_expires_at>clock_timestamp() AND agent_id=$3
            AND deleted_at IS NULL AND coordinate=$4 AND context=$5 FOR UPDATE",
    )
    .bind(job.id)
    .bind(job.token)
    .bind(job.agent_id)
    .bind(&job.coordinate)
    .bind(&job.context)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Failure::LostLease)?;
    let mut plan: Plan = serde_json::from_value(value)?;
    if plan.action == Action::Known {
        discovery::complete_recorded_known(&mut tx, job.id, job.token).await?;
        tx.commit().await?;
        return Ok(());
    }
    if !queue::enabled(&mut tx).await? {
        sqlx::query(
            "UPDATE public.contact_discovery_jobs SET status='retry', lease_token=NULL,lease_expires_at=NULL WHERE id=$1"
        ).bind(job.id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(());
    }
    let mut info: Observation = serde_json::from_value(job.coordinate.clone())?;
    if let Some(owner) = &mut plan.owner {
        owner.validate(&job.context, &info)?;
        if info.kind == Kind::InstantMessaging && info.platform.is_none() {
            info.platform.clone_from(&owner.messaging_platform);
        }
    }
    let contacts = all(&mut tx, job.agent_id).await?;
    let default = coordinates::default_country(&mut tx).await?;
    let mut target = known(&contacts, &info, default)?;
    let status = if target.is_some() {
        "success"
    } else {
        match plan.action {
            Action::Ignore => "ignored",
            Action::Unresolved => "unresolved",
            Action::Create | Action::Enrich => {
                target = record(&mut tx, job.agent_id, contacts, &plan, info).await?;
                if target.is_some() { "success" } else { "retry" }
            }
            Action::Known => unreachable!(),
        }
    };
    sqlx::query(
        "UPDATE public.contact_discovery_jobs SET status=$2,contact_item_id=$3,lease_token=NULL,
          lease_expires_at=NULL,last_error=NULL,prepared=CASE WHEN $2='retry' THEN NULL ELSE prepared END WHERE id=$1"
    ).bind(job.id).bind(status).bind(target).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn record(
    db: &mut PgConnection,
    agent: i32,
    contacts: Vec<Contact>,
    plan: &Plan,
    info: Observation,
) -> Result<Option<Uuid>, Failure> {
    let owner = plan
        .owner
        .as_ref()
        .filter(|o| o.status == Status::Identified)
        .ok_or(Failure::Invalid)?;
    let existing = if plan.action == Action::Create {
        if plan.expected_directory_fingerprint.as_deref()
            != Some(directory_fingerprint(&contacts).as_str())
        {
            return Ok(None);
        }
        None
    } else {
        let id = plan.contact_item_id.ok_or(Failure::Invalid)?;
        let Some(contact) = contacts.into_iter().find(|c| c.memory_item_id == id) else {
            return Ok(None);
        };
        if plan.expected_contact_fingerprint.as_deref() != Some(fingerprint(&contact).as_str()) {
            return Ok(None);
        }
        Some(contact)
    };
    let mut coordinates = Coordinates::default();
    let mut email = None;
    let mut channel = None;
    match info.kind {
        Kind::Email => email = Some(info.normalized_value),
        Kind::Phone => coordinates.phone_numbers.push(PhoneNumber {
            label: String::new(),
            number: info.normalized_value,
            country: info.country,
        }),
        Kind::PostalAddress => coordinates.postal_addresses.push(PostalAddress {
            street: info.value,
            country: info.country,
            ..Default::default()
        }),
        Kind::InstantMessaging => {
            let key = info.key(&NativePhone).map_err(|_| Failure::Invalid)?;
            if key.platform.is_empty() || key.value.is_empty() {
                return Err(Failure::Invalid);
            }
            channel = Some((key.platform, key.value));
        }
    }
    Ok(Some(
        edits::apply_observation(
            db,
            agent,
            existing,
            &owner.display_name,
            email,
            channel,
            coordinates,
        )
        .await?,
    ))
}

pub(crate) async fn process(
    pool: &PgPool,
    provider: &impl Provider,
    stop: &CancellationToken,
) -> Result<usize, Failure> {
    let Some(job) = queue::claim(pool, provider).await? else {
        return Ok(0);
    };
    let result = tokio::select! {
        biased;
        _ = stop.cancelled() => Err(Failure::Interrupted),
        result = tokio::time::timeout(Duration::from_secs(120),async {
            prepare(pool,&job,provider).await?;
            apply(pool,&job).await
        }) => result.unwrap_or(Err(Failure::Timeout)),
    };
    if let Err(failure) = result {
        queue::release(pool, &job, failure).await?;
        if failure == Failure::Interrupted {
            return Err(failure);
        }
        if failure == Failure::Budget {
            return Ok(0);
        }
    }
    Ok(1)
}

/// Stage observations in the admission transaction. Only the current text
/// is scanned. Context from the same authorized interaction helps attribution.
pub(crate) async fn capture_in(
    db: &mut PgConnection,
    agent: i32,
    kind: &str,
    reference: Uuid,
    text: &str,
    history: &[crate::app::harness::contracts::PromptMessage],
    speakers: (&str, &str),
) -> Result<u64, sqlx::Error> {
    let (inserted, _) = observations_in(db, agent, kind, reference, text, history, speakers).await?;
    Ok(inserted)
}

/// Keep the dispatch trace and the discovery queue on exactly the same
/// visible input. A replay may insert no jobs but still needs its observations.
pub(crate) async fn capture_work_in(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
    current: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    let (_, infos) = observations_in(db, agent, "work", work, current, &[], ("", "")).await?;
    Ok(infos)
}

async fn observations_in(
    db: &mut PgConnection,
    agent: i32,
    kind: &str,
    reference: Uuid,
    text: &str,
    history: &[crate::app::harness::contracts::PromptMessage],
    speakers: (&str, &str),
) -> Result<(u64, Vec<Value>), sqlx::Error> {
    use crate::app::harness::contracts::PromptRole;
    let current_text = detection::visible(text);
    if current_text.is_empty() || !queue::enabled(db).await? {
        return Ok((0, Vec::new()));
    }
    let region = coordinates::default_country(db).await?;
    let coordinates = detection::detect(&current_text, (!region.is_empty()).then_some(region));
    if coordinates.is_empty() {
        return Ok((0, Vec::new()));
    }
    let mut messages = Vec::new();
    for message in history.iter().skip(history.len().saturating_sub(50)) {
        let (speaker, kind) = match message.role {
            PromptRole::User => (speakers.0, "human"),
            PromptRole::Assistant => (speakers.1, "AI"),
            _ => continue,
        };
        let text = detection::visible(&message.content);
        if !text.trim().is_empty() {
            messages.push(json!({"speaker":speaker.chars().take(500).collect::<String>(),"kind":kind,
                "text":text.chars().skip(text.chars().count().saturating_sub(4000)).collect::<String>()}));
        }
    }
    let source = Source {
            agent_id: agent,
            source_kind: kind.to_owned(),
            source_ref: reference.to_string(),
            current_text,
            messages,
            coordinates,
    };
    let inserted = queue::enqueue_in(db, &source)
        .await
        .map_err(|_| sqlx::Error::Protocol("Contact capture failed".into()))?;
    Ok((inserted, source.coordinates))
}

/// Memory uses the same offline detector as contact capture. No observation
/// is queued by this check.
pub(crate) async fn contains_coordinates(
    db: &mut PgConnection,
    fields: &[&str],
) -> Result<bool, sqlx::Error> {
    let region = coordinates::default_country(db).await?;
    let country = (!region.is_empty()).then_some(region);
    Ok(fields.iter().any(|field| {
        !detection::detect(field, country).is_empty()
            || (field.contains('<') && !detection::detect(&detection::visible(field), country).is_empty())
    }))
}
