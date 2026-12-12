//! Manual Memory inspection proposes findings without applying them.
use crate::{
    app::{contact, llm::configured_embeddings},
    core::{http::ApiError, params},
};
use caseless::Caseless;
use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection};
use std::{collections::HashSet, sync::LazyLock};
use uuid::Uuid;

#[derive(FromRow)]
struct Note {
    id: Uuid,
    revision: i32,
    title: String,
    search_text: String,
    temporal: Option<Value>,
    fact: Option<Value>,
    managed_source_kind: Option<String>,
    backed: bool,
    meaningful_at: DateTime<Utc>,
    old: bool,
    score: Option<f64>,
    contact: Option<Uuid>,
    topics: Vec<Uuid>,
}

fn normalized(input: &str) -> String {
    input
        .chars()
        .default_case_fold()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn contradiction(a: &str, b: &str) -> Option<(String, bool, bool)> {
    const CORRECTIONS: [&str; 15] = [
        "correction",
        "contrairement",
        "désormais",
        "dorénavant",
        "en fait",
        "n'est plus",
        "ne doit plus",
        "ne sont plus",
        "remplace",
        "actually",
        "contrary",
        "from now on",
        "no longer",
        "instead of",
        "replaces",
    ];
    const NEGATIONS: [&str; 9] = [
        " ne ", " n'", " pas ", " plus ", " jamais ", " no ", " not ", "n't ", " never ",
    ];
    let correction = |text: &str| {
        CORRECTIONS
            .into_iter()
            .find(|marker| text.contains(*marker))
    };
    let negated = |text: &str| NEGATIONS.iter().any(|marker| text.contains(*marker));
    let (left, right) = (correction(a), correction(b));
    if left.is_none() && right.is_none() && negated(a) == negated(b) {
        return None;
    }
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\pL][\w'-]{2,}").unwrap());
    fn words(text: &str) -> HashSet<&str> {
        WORD.find_iter(text).map(|m| m.as_str()).collect()
    }
    let (first, second) = (words(a), words(b));
    let shorter = first.len().min(second.len());
    if shorter == 0 || first.intersection(&second).count() * 100 < shorter * 45 {
        return None;
    }
    let reason = left
        .or(right)
        .map(|marker| format!("explicit_marker:{marker}"))
        .unwrap_or_else(|| "opposite_negation".to_owned());
    Some((reason, left.is_some(), right.is_some()))
}

async fn propose(
    db: &mut PgConnection,
    item: &Note,
    other: Option<&Note>,
    kind: &str,
    threshold: f64,
    action: &str,
    details: Value,
) -> Result<u64, sqlx::Error> {
    let mut keys = vec![format!("{}@{}", item.id, item.revision)];
    if let Some(other) = other {
        keys.push(format!("{}@{}", other.id, other.revision));
        keys.sort();
    }
    let key = hex::encode(Sha256::digest(format!("{kind}:{}", keys.join(":"))));
    Ok(sqlx::query("INSERT INTO public.memory_findings
        (id,kind,primary_item_id,related_item_id,primary_revision,related_revision,score,threshold,proposed_action,fingerprint,details)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT(fingerprint) DO NOTHING")
        .bind(kind).bind(item.id).bind(other.map(|n|n.id)).bind(item.revision).bind(other.map(|n|n.revision))
        .bind(other.and_then(|n|n.score)).bind(threshold).bind(action).bind(key).bind(details)
        .execute(db).await?.rows_affected())
}

pub(super) async fn setting(db: &mut PgConnection, key: &str) -> Result<f64, ApiError> {
    let stored = params::stored_value_in(db, key).await?;
    params::normalized_runtime_value(key, stored.as_deref())
        .and_then(|v| v.parse().ok())
        .ok_or_else(ApiError::internal)
}

pub(super) async fn detect(db: &mut PgConnection, agent: i32, id: Uuid) -> Result<u64, ApiError> {
    let aging = setting(db, "MEMORY_AGING_AFTER_DAYS").await?;
    let threshold = setting(db, "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD").await?;
    let key = configured_embeddings::current(db)
        .await?
        .map(|model| model.key());
    let fingerprint:String=sqlx::query_scalar("SELECT semantic_fingerprint FROM public.memory_items
        WHERE id=$1 AND owner_agent_id=$2 AND node_kind='memory' AND NOT source_managed AND deleted_at IS NULL FOR SHARE")
        .bind(id).bind(agent).fetch_one(&mut *db).await?;
    let notes: Vec<Note> = sqlx::query_as(include_str!("findings.sql"))
        .bind(id)
        .bind(key)
        .bind(fingerprint)
        .bind(agent)
        .bind(threshold)
        .fetch_all(&mut *db)
        .await?;
    let Some((note, others)) = notes.split_first() else {
        return Ok(0);
    };
    let mut count = 0;
    if !note.old && note.meaningful_at <= Utc::now() - chrono::Duration::days(aging as i64) {
        count += propose(
            db,
            note,
            None,
            "aging",
            aging,
            "mark_old",
            json!({"meaningful_at":note.meaningful_at.to_rfc3339()}),
        )
        .await?;
    }
    let fact = normalized(&note.search_text);
    let text = |n: &Note| {
        format!(" {} {} ", n.title, n.search_text)
            .chars()
            .default_case_fold()
            .collect::<String>()
    };
    for other in others {
        if other.temporal != note.temporal
            || (other.fact.is_some() && note.fact.is_some() && note.fact != other.fact)
        {
            continue;
        }
        if other.backed {
            let evidence = if other.managed_source_kind.as_deref() == Some("messenger_contact") {
                contact::resources::memory_contains_fact(db, agent, other.id, &fact).await?
            } else {
                !fact.is_empty() && normalized(&other.search_text).contains(&fact)
            };
            if !evidence {
                continue;
            }
        } else if other.id < note.id || other.contact != note.contact || other.topics != note.topics
        {
            continue;
        }
        if !other.backed
            && let Some((signal, left, right)) = contradiction(&text(note), &text(other))
        {
            let primary = if left != right {
                left
            } else {
                note.meaningful_at >= other.meaningful_at
            };
            let canonical = if primary { note.id } else { other.id };
            count += propose(
                db,
                note,
                Some(other),
                "contradiction",
                threshold,
                "keep_newest",
                json!({"signal":signal,"proposed_canonical_item_id":canonical}),
            )
            .await?;
        } else {
            let canonical = if other.backed
                || (other.meaningful_at, other.id) < (note.meaningful_at, note.id)
            {
                other.id
            } else {
                note.id
            };
            count += propose(
                db,
                note,
                Some(other),
                "duplicate",
                threshold,
                "merge_keep_oldest",
                json!({"proposed_canonical_item_id":canonical}),
            )
            .await?;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn contradictory_facts_require_substantial_lexical_overlap() {
        assert_eq!(
            contradiction(
                " the project uses fresh water ",
                " the project does not use fresh water "
            )
            .unwrap()
            .0,
            "opposite_negation"
        );
        assert_eq!(
            contradiction(
                " projet dédié aux jardins ",
                " désormais projet dédié aux jardins "
            )
            .unwrap()
            .0,
            "explicit_marker:désormais"
        );
        assert!(contradiction(" project near bridge ", " correction tropical plants ").is_none());
    }
}
