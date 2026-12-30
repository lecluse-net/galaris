//! Recover interrupted journal entries under the caller's per-agent lock.
//! A savepoint per candidate keeps bad legacy rows pending without rolling
//! back unrelated successful decisions or duplicating their provenance.
use super::*;
use crate::{
    app::memory::{items, realtime},
    core::editorial::{
        fragment::{Profile, escape_text, normalize_fragment, parse_fragment},
        safe_text,
    },
};
use caseless::Caseless;
use sqlx::Acquire;

mod note;
#[cfg(test)]
#[path = "../tests/acquisition/consolidation/mod.rs"]
mod tests;

#[derive(sqlx::FromRow)]
struct Record {
    id: Uuid,
    agent_id: i32,
    action: String,
    target_item_id: Option<Uuid>,
    title: String,
    content: String,
    keywords: Value,
    source_kind: String,
    source_ref: String,
    metadata: Value,
}

fn pending() -> sqlx::Error {
    sqlx::Error::Protocol("Memory acquisition requires further resolution".into())
}

pub(super) async fn resolve(tx: &mut Tx<'_>, agent: i32) -> Result<(), InferenceError> {
    let (applied, failed) = batch(tx, agent)
        .await
        .map_err(|_| InferenceError::Storage)?;
    if failed > 0 {
        tracing::warn!(
            agent,
            applied,
            failed,
            "Unresolved Memory acquisitions left pending"
        );
    }
    Ok(())
}

async fn batch(tx: &mut Tx<'_>, agent: i32) -> Result<(usize, usize), sqlx::Error> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT c.id FROM public.memory_candidates c
        JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
        WHERE c.agent_id=$1 AND c.status='pending' AND c.deleted_at IS NULL
        ORDER BY c.created_at,c.id",
    )
    .bind(agent)
    .fetch_all(&mut **tx)
    .await?;
    let (mut applied, mut failed) = (0, 0);
    for id in ids {
        let mut savepoint = tx.begin().await?;
        match apply(&mut savepoint, agent, id).await {
            Ok(changed) => {
                savepoint.commit().await?;
                applied += usize::from(changed);
            }
            Err(error) => {
                savepoint.rollback().await?;
                // Retry transaction failures through the owning automation job.
                if error
                    .as_database_error()
                    .and_then(|e| e.code())
                    .is_some_and(|c| c.starts_with("40"))
                {
                    return Err(error);
                }
                failed += 1;
            }
        }
    }
    if applied > 0 {
        realtime::invalidate_agent(tx, agent).await?;
    }
    Ok((applied, failed))
}

async fn apply(db: &mut PgConnection, agent: i32, id: Uuid) -> Result<bool, sqlx::Error> {
    let Some(mut row) = sqlx::query_as::<_, Record>(
        "SELECT id,agent_id,action,target_item_id,title,content,
        keywords,source_kind,source_ref,metadata FROM public.memory_candidates
        WHERE id=$1 AND agent_id=$2 AND status='pending' AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(agent)
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(false);
    };
    let words: Vec<String> = serde_json::from_value(row.keywords.clone()).map_err(|_| pending())?;
    let mut fields = vec![row.title.as_str(), row.content.as_str()];
    fields.extend(words.iter().map(String::as_str));
    let merge = row.action == "create"
        && row.target_item_id.is_some()
        && row.metadata["deduplication_decision"] == "merge";
    if matches!(row.action.as_str(), "create" | "update" | "contradict")
        && !merge
        && contact::acquisition::contains_coordinates(db, &fields).await?
    {
        row.action = "skip".into();
        row.target_item_id = None;
        row.title = "Contact coordinates omitted".into();
        row.content=concat!(
            "Contact coordinates belong in Contacts and cannot be copied into a personal memory. ",
            "The conversation's contact-discovery pipeline handles their owner and storage. ",
            "For an explicit address-book change, use contact_list/contact_get and contact_create/contact_update when authorized. ",
            "For a separate preference or decision, retry with only that fact and the person's name, ",
            "without the email, phone, postal address or messaging identifier."
        ).into();
        row.keywords = json!([]);
        row.metadata = json!({"rejection_reason":"contact_coordinates"});
    }
    if !row.metadata.is_object() {
        return Err(pending());
    }
    let mut status = "rejected";
    if row.action != "skip" {
        // Do not turn a conversation-scoped or evidence-bound record into
        // an independent note if we cannot reproduce all its constraints.
        if [
            "scope_mode",
            "contact_item_id",
            "topic_item_id",
            "evidence_validator",
            "memory_role",
        ]
        .iter()
        .any(|k| !row.metadata[*k].is_null())
            || !safe_text(&row.content)
            || !safe_text(&row.title)
            || !safe_text(&row.metadata.to_string())
            || words.iter().any(|s| !safe_text(s))
        {
            return Err(pending());
        }
        let (item, merged) = match row.action.as_str() {
            "create" => note::create(db, &mut row, words, merge).await?,
            "update" => (note::update(db, &mut row, words).await?, false),
            "link" | "contradict" => (link(db, &mut row, words).await?, false),
            _ => return Err(pending()),
        };
        status = if merged { "merged" } else { "accepted" };
        row.metadata["result_memory_id"] = json!(item);
        row.metadata["result_source_backed"] = json!(false);
    }
    row.metadata["resolution"] = json!("automatic");
    sqlx::query(
        "UPDATE public.memory_candidates SET action=$2,target_item_id=$3,title=$4,
        content=$5,keywords=$6,metadata=$7,status=$8,reviewed_at=clock_timestamp(),reviewed_by=NULL,
        updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id)
    .bind(row.action)
    .bind(row.target_item_id)
    .bind(row.title)
    .bind(row.content)
    .bind(row.keywords)
    .bind(row.metadata)
    .bind(status)
    .execute(db)
    .await?;
    Ok(true)
}

async fn link(
    db: &mut PgConnection,
    row: &mut Record,
    words: Vec<String>,
) -> Result<Uuid, sqlx::Error> {
    let from = row.target_item_id.ok_or_else(pending)?;
    let target = items::head(db, from, Some(row.agent_id), true)
        .await?
        .ok_or_else(pending)?;
    let contradiction = row.action == "contradict";
    if contradiction
        && !row.metadata["target_revision"].is_null()
        && row.metadata["target_revision"] != target.revision
    {
        return Err(pending());
    }
    let to = if contradiction && row.metadata["other_item_id"].is_null() {
        // A contradictory claim is new evidence, even when it renders
        // identically to an existing note. Retain the original as target.
        note::create(db, row, words, false).await?.0
    } else {
        let to: Uuid =
            serde_json::from_value(row.metadata["other_item_id"].clone()).map_err(|_| pending())?;
        if from == to || !row.metadata["atomic_fact"].is_null() {
            return Err(pending());
        }
        items::head(db, to, Some(row.agent_id), false)
            .await?
            .ok_or_else(pending)?;
        to
    };
    let relation = if contradiction {
        "contradicts"
    } else {
        "related"
    };
    let confidence = match &row.metadata["confidence"] {
        Value::Null => 1.0,
        v => v
            .as_f64()
            .filter(|x| (0.0..=1.0).contains(x))
            .ok_or_else(pending)?,
    };
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,
        confidence,suggested,created_by_agent_id,metadata)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,false,$5,$6)",
    )
    .bind(from)
    .bind(to)
    .bind(relation)
    .bind(if confidence == 0.0 { 1.0 } else { confidence })
    .bind(row.agent_id)
    .bind(json!({"acquisition_id":row.id}))
    .execute(db)
    .await?;
    Ok(if contradiction { to } else { from })
}
