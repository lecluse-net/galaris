//! Combine authorized MemorySearchItems without comparing scores from different indexes.
use std::{cmp::Reverse, collections::HashSet, sync::LazyLock};

use chrono::{NaiveDate, Utc};
use regex::Regex;
use serde_json::Value;

use super::{
    chronology::{self, Dimension, Period},
    excerpt::{STOPWORDS, stem, terms},
    lexical::{fold, personal_subject},
    ranking::{entity_groups, names},
};

mod detail;
mod identity;
mod reference;
mod storage;
#[cfg(test)]
mod tests;

pub(crate) use reference::{ReferenceQuestion, reference_question};

const WINDOW: usize = 16;
const MAX_CANDIDATES: usize = 500;
const KINDS: [&[&str]; 3] = [
    &["facture", "factures", "invoice", "invoices"],
    &["devis", "quotation", "quotations", "quote", "quotes"],
    &[
        "bon de livraison",
        "bons de livraison",
        "delivery note",
        "delivery notes",
    ],
];
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+(?:[-./][\p{L}\p{N}]+)*").unwrap());

fn names_with_limit(query: &str, limit: usize) -> Vec<Vec<String>> {
    entity_groups(query, true, limit)
}

fn query_terms(query: &str) -> Vec<String> {
    terms(&resource_query_terms(query))
}

pub(crate) fn resource_query_terms(query: &str) -> String {
    static RAW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""|\b(?i:or)\b|(?:^|\s)-"#).unwrap());
    static FILLER: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        "
        avant autre before concerning concernant could donne find il je le la new on please
        regarding remind reprenons retrouve tiens yesterday hier unknown inconnu
        est-ce peux-tu pouvez-vous retrouver trouver trouverais affiche afficher montrer montre consulter
        cherche chercher recherche search show fetch get retrieve latest last dernier derniere derniers dernieres
        mes my propre own".split_whitespace().collect()
    });
    if RAW.is_match(query) {
        return query.to_owned();
    }
    let folded = fold(query);
    let mut seen = HashSet::new();
    let words = TOKEN
        .find_iter(&folded)
        .map(|m| m.as_str())
        .filter(|w| !FILLER.contains(*w) && !STOPWORDS.contains(*w) && seen.insert(*w))
        .collect::<Vec<_>>();
    words.join(" ")
}

// Surround phrases with word boundaries for literal containment.
fn phrase(text: &str) -> String {
    let folded = fold(text);
    let words = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    format!(" {} ", words.join(" "))
}

fn references(text: &str) -> HashSet<String> {
    TOKEN
        .find_iter(&fold(text))
        .map(|m| m.as_str())
        .filter(|s| s.chars().any(char::is_alphabetic) && s.chars().any(char::is_numeric))
        .map(str::to_owned)
        .collect()
}

struct Query {
    phrase: String,
    references: HashSet<String>,
    terms: HashSet<String>,
    requested: [bool; 3],
    question: Option<ReferenceQuestion>,
    detail: Option<detail::Detail>,
    period: Option<Period>,
    prefer_contact: bool,
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct Evidence {
    exact_title: bool,
    exact_source_references: usize,
    exact_references: usize,
    phrase_in_title: bool,
    supported: bool,
    coverage: usize,
    kind: bool,
    passage_terms: usize,
    title_terms: usize,
    contact: bool,
    position: Reverse<usize>,
}

impl Query {
    fn evidence(&self, hit: &Value, position: usize) -> Evidence {
        let title = hit["title"].as_str().unwrap_or_default();
        let excerpt = hit["excerpt"].as_str().unwrap_or_default();
        let normalized = phrase(title);
        let source = matches!(
            hit["node_kind"].as_str(),
            Some("document" | "file" | "attachment")
        );
        let exact_references = if self.references.is_empty() {
            0
        } else {
            self.references.intersection(&references(title)).count()
        };
        let title_words = terms(title)
            .into_iter()
            .filter(|w| self.terms.contains(w))
            .collect::<HashSet<_>>();
        let passage_words = terms(excerpt)
            .into_iter()
            .filter(|w| self.terms.contains(w))
            .collect::<HashSet<_>>();
        let kind = KINDS.iter().position(|aliases| {
            aliases
                .iter()
                .any(|a| normalized.starts_with(&format!(" {a} ")))
        });
        let supported = if let Some(period) = &self.period {
            period
                .discussion
                .as_ref()
                .is_some_and(|question| question.supports(title, excerpt))
        } else {
            self.detail
                .as_ref()
                .is_some_and(|question| question.supports(title, excerpt))
        };
        Evidence {
            exact_title: self.phrase.len() > 2 && normalized == self.phrase,
            exact_source_references: if source { exact_references } else { 0 },
            exact_references,
            phrase_in_title: self.phrase.len() > 2 && normalized.contains(&self.phrase),
            supported,
            coverage: title_words.union(&passage_words).count(),
            kind: kind.is_some_and(|k| self.requested[k]),
            passage_terms: passage_words.len(),
            title_terms: title_words.len(),
            contact: hit["contact_match"].as_bool().unwrap_or(false),
            position: Reverse(position),
        }
    }
}

pub(in crate::app::memory) fn rank_date(period: &Period, hit: &Value) -> Option<NaiveDate> {
    let fallback;
    let metadata = if hit["chronology"].is_object() {
        &hit["chronology"]
    } else {
        fallback = chronology::dates::metadata(
            hit["title"].as_str().unwrap_or_default(),
            &Value::Null,
            None,
        );
        &fallback
    };
    let date = |key: &str| metadata[key].as_str()?.parse::<NaiveDate>().ok();
    let year = |key: &str| NaiveDate::from_ymd_opt(metadata[key].as_i64()?.try_into().ok()?, 1, 1);
    let source = date("source_date");
    let dates = match period.dimension {
        Dimension::Covered => [year("covered_year"), None, None],
        Dimension::Historical => [source, year("covered_year"), year("mentioned_year")],
        Dimension::EventOrWritten => [date("event_date"), source, None],
        Dimension::Written => [source, None, None],
    };
    dates
        .into_iter()
        .flatten()
        .filter(|date| *date < period.end && period.start.is_none_or(|start| *date >= start))
        .max()
}

pub(crate) fn rank(input: &Value, memory: Vec<Value>, indexed: Vec<Value>) -> Vec<Value> {
    let text = input["query"].as_str().unwrap_or_default();
    let period = if input["target_at"].is_null() {
        chronology::parse(text, Utc::now())
    } else {
        None
    };
    let question = reference_question(text);
    if indexed.is_empty() && period.is_none() && question.is_none() {
        return memory;
    }
    let phrase = phrase(text);
    let query = Query {
        requested: KINDS.map(|aliases| aliases.iter().any(|a| phrase.contains(&format!(" {a} ")))),
        phrase,
        references: references(text),
        terms: query_terms(text).into_iter().collect(),
        question,
        detail: if period.is_none() {
            detail::parse(text)
        } else {
            None
        },
        period,
        prefer_contact: !personal_subject(&fold(text)),
    };
    let limit = input["limit"]
        .as_u64()
        .unwrap_or(MAX_CANDIDATES as u64)
        .min(MAX_CANDIDATES as u64) as usize;
    let mut memory = memory.into_iter().take(MAX_CANDIDATES);
    let mut indexed = indexed.into_iter().take(MAX_CANDIDATES);
    let mut seen = HashSet::new();
    let mut ranked = Vec::new();
    // Complete windows preserve the prefix when the caller expands its search.
    while memory.len() > 0 || indexed.len() > 0 {
        let mut batch = Vec::with_capacity(WINDOW * 2);
        // An indexed source wins over its Memory projection in the same window.
        for (resource, stream) in [(true, &mut indexed), (false, &mut memory)] {
            for (position, hit) in stream.take(WINDOW).enumerate() {
                if !resource
                    && query.question.as_ref().is_some_and(|q| {
                        !q.has_evidence(
                            hit["title"].as_str().unwrap_or_default(),
                            &[hit["excerpt"].as_str().unwrap_or_default()],
                        )
                    })
                {
                    continue;
                }
                if seen.insert(hit["uri"].as_str().unwrap_or_default().to_owned()) {
                    batch.push((query.evidence(&hit, position), hit));
                }
            }
        }
        batch.sort_by(|a, b| b.0.cmp(&a.0));
        ranked.extend(batch);
        if query.period.is_none() && ranked.len() >= limit {
            break;
        }
    }
    if let Some(period) = &query.period {
        let mut dated = ranked
            .into_iter()
            .filter_map(|(evidence, hit)| {
                let date = rank_date(period, &hit)?;
                Some((
                    (
                        query.prefer_contact && evidence.contact,
                        period.dimension == Dimension::EventOrWritten && evidence.supported,
                        date,
                    ),
                    hit,
                ))
            })
            .collect::<Vec<_>>();
        dated.sort_by_key(|(key, _)| Reverse(*key));
        return dated.into_iter().take(limit).map(|(_, hit)| hit).collect();
    }
    ranked.into_iter().take(limit).map(|(_, hit)| hit).collect()
}
