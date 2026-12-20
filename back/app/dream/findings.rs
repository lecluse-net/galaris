//! Manual Memory inspection proposes findings without applying them.
use crate::{
    app::{
        contact,
        llm::configured_embeddings,
        memory::{self, FindingCandidate as Note, ProposedFinding},
    },
    core::{http::ApiError, params},
};
use caseless::Caseless;
use chrono::Utc;
use regex::Regex;
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::{collections::HashSet, sync::LazyLock};
use uuid::Uuid;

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

fn proposal(
    item: &Note,
    other: Option<&Note>,
    kind: &'static str,
    threshold: f64,
    action: &'static str,
    details: Value,
) -> ProposedFinding {
    ProposedFinding {
        kind,
        primary: (item.id, item.revision),
        related: other.map(|n| (n.id, n.revision)),
        score: other.and_then(|n| n.score),
        threshold,
        action,
        details,
    }
}

pub(super) async fn detect(db: &mut PgConnection, agent: i32, id: Uuid) -> Result<u64, ApiError> {
    let names = ["MEMORY_AGING_AFTER_DAYS", "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD"];
    let values = params::stored_values_in(&mut *db, &names).await?;
    let read = |name: &str| {
        params::normalized_runtime_value(name, values.get(name).and_then(|v| v.as_deref()))
            .and_then(|v| v.parse::<f64>().ok())
            .ok_or_else(ApiError::internal)
    };
    let (aging, threshold) = (read(names[0])?, read(names[1])?);
    let key = configured_embeddings::current_key(db).await?;
    let notes = memory::finding_candidates(db, agent, id, key, threshold).await?;
    let Some((note, others)) = notes.split_first() else {
        return Ok(0);
    };
    let mut proposals = Vec::new();
    if !note.old && note.meaningful_at <= Utc::now() - chrono::Duration::days(aging as i64) {
        proposals.push(proposal(
            note,
            None,
            "aging",
            aging,
            "mark_old",
            json!({"meaningful_at":note.meaningful_at.to_rfc3339()}),
        ));
    }
    if others.is_empty() {
        return Ok(memory::propose_findings(db, &proposals).await?);
    }
    let fact = normalized(&note.search_text);
    let text = |n: &Note| {
        format!(" {} {} ", n.title, n.search_text)
            .chars()
            .default_case_fold()
            .collect::<String>()
    };
    let relevant = |other: &&Note| {
        other.temporal == note.temporal
            && (other.fact.is_none() || note.fact.is_none() || note.fact == other.fact)
    };
    let contacts = others
        .iter()
        .filter(relevant)
        .filter(|n| n.backed && n.managed_source_kind.as_deref() == Some("messenger_contact"))
        .map(|n| n.id)
        .collect::<Vec<_>>();
    let matching = if contacts.is_empty() {
        Default::default()
    } else {
        contact::resources::memories_containing_fact(db, agent, &contacts, &fact).await?
    };
    let original = text(note);
    for other in others.iter().filter(relevant) {
        if other.backed {
            let evidence = if other.managed_source_kind.as_deref() == Some("messenger_contact") {
                matching.contains(&other.id)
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
            && let Some((signal, left, right)) = contradiction(&original, &text(other))
        {
            let primary = if left != right {
                left
            } else {
                note.meaningful_at >= other.meaningful_at
            };
            let canonical = if primary { note.id } else { other.id };
            proposals.push(proposal(
                note,
                Some(other),
                "contradiction",
                threshold,
                "keep_newest",
                json!({"signal":signal,"proposed_canonical_item_id":canonical}),
            ));
        } else {
            let canonical = if other.backed
                || (other.meaningful_at, other.id) < (note.meaningful_at, note.id)
            {
                other.id
            } else {
                note.id
            };
            proposals.push(proposal(
                note,
                Some(other),
                "duplicate",
                threshold,
                "merge_keep_oldest",
                json!({"proposed_canonical_item_id":canonical}),
            ));
        }
    }
    Ok(memory::propose_findings(db, &proposals).await?)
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
