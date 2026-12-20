//! Dream projects canonical Process rows in the receipt transaction. A change of
//! owner retires the prior projection, including its private revision history.
use super::{Draft, ProjectionError, Source, render};
use crate::app::{memory::link_reconciliation, process};
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

const DEFINITION: &str = "process_definition";
const RUN: &str = "process_run";

pub(crate) async fn project_process(
    tx: &mut Transaction<'_, Postgres>,
    kind: &str,
    id: &str,
) -> Result<i32, sqlx::Error> {
    link_reconciliation::lock(tx).await?;
    let projected = match kind {
        "definition" => {
            let id = id.parse::<i32>().map_err(|_| invalid_subject())?;
            definition(tx, id).await.map(|(_, projected)| projected)
        }
        "run" => run(tx, Uuid::parse_str(id).map_err(|_| invalid_subject())?).await,
        _ => return Err(invalid_subject()),
    };
    projected.map(i32::from).map_err(|error| match error {
        ProjectionError::Storage(error) => error,
        ProjectionError::Conflict => {
            sqlx::Error::Protocol("Invalid private Process projection".into())
        }
    })
}

fn invalid_subject() -> sqlx::Error {
    sqlx::Error::Protocol("Invalid Process projection subject".into())
}

async fn replace(
    db: &mut PgConnection,
    kind: &'static str,
    reference: String,
    next: Option<(i32, Draft)>,
) -> Result<Option<Uuid>, ProjectionError> {
    let existing: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT id,owner_agent_id FROM public.memory_items
         WHERE managed_source_kind=$1 AND managed_source_ref=$2 AND deleted_at IS NULL
         FOR UPDATE",
    )
    .bind(kind)
    .bind(&reference)
    .fetch_optional(&mut *db)
    .await?;
    let mut pointer = None;
    if let Some((id, owner)) = existing {
        if next.as_ref().is_some_and(|(agent, _)| *agent == owner) {
            pointer = Some(id);
        } else {
            Source {
                kind,
                reference: reference.clone(),
                owner,
                pointer: Some(id),
            }
            .retire(db)
            .await?;
        }
    }
    let Some((owner, draft)) = next else {
        return Ok(None);
    };
    let source = Source {
        kind,
        reference,
        owner,
        pointer,
    };
    let item = source.persist(db, draft, false).await?;
    Ok(Some(item))
}

async fn definition(
    db: &mut PgConnection,
    id: i32,
) -> Result<(Option<String>, bool), ProjectionError> {
    let current = process::memory_definition(db, id).await?;
    let draft = match &current {
        Some(process::MemoryDefinition {
            owner: Some(owner),
            label,
            description,
        }) => Some((
            *owner,
            render::procedure(id, label, description.as_deref().unwrap_or_default())?,
        )),
        _ => None,
    };
    let item = replace(db, DEFINITION, format!("{DEFINITION}:{id}"), draft).await?;
    if let Some(item) = item {
        link_reconciliation::process(db, item).await?;
    }
    Ok((current.map(|d| d.label), item.is_some()))
}

async fn run(db: &mut PgConnection, id: Uuid) -> Result<bool, ProjectionError> {
    // Read neither input nor credentials. A native run has no external result projection.
    let current = process::memory_run(db, id).await?;
    let reference = format!("{RUN}:{id}");
    let Some(run) = current else {
        replace(db, RUN, reference, None).await?;
        return Ok(false);
    };
    let (definition_label, _) = definition(db, run.process_id).await?;
    let label = run
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(definition_label)
        .unwrap_or_else(|| format!("Process {}", run.process_id));
    let draft = render::result(id, run.process_id, &label, &run.output)?;
    let owner = run.launcher_agent_id;
    if let Some(item) = replace(db, RUN, reference, Some((owner, draft))).await? {
        link_reconciliation::process(db, item).await?;
    }
    prune(db, owner, run.process_id).await?;
    Ok(true)
}

async fn prune(db: &mut PgConnection, owner: i32, process: i32) -> Result<(), ProjectionError> {
    // Rank canonical successes, including runs with no output. Filter by owner
    // and procedure before scanning projections so other procedures cannot
    // crowd old results out of the retention pass.
    let stale: Vec<(Uuid, String)> = sqlx::query_as(&format!(
        "WITH keep AS ({})
         SELECT id,managed_source_ref FROM public.memory_items m
         WHERE source_managed AND deleted_at IS NULL AND owner_agent_id=$1
           AND managed_source_kind='process_run'
           AND metadata->>'process_definition_id'=$2::integer::text
           AND managed_source_ref='process_run:'||(metadata->>'process_run_id')
           AND NOT EXISTS (SELECT FROM keep WHERE reference=m.managed_source_ref)
         ORDER BY id FOR UPDATE OF m",
        process::RECENT_SUCCESSES,
    ))
    .bind(owner)
    .bind(process)
    .fetch_all(&mut *db)
    .await?;
    for (id, reference) in stale {
        Source {
            kind: RUN,
            reference,
            owner,
            pointer: Some(id),
        }
        .retire(db)
        .await?;
    }
    Ok(())
}
