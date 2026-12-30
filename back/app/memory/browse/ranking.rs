//! Global lexical and vector ranking for the library. Callers merge sources
//! only for the same item snapshot, before passing the bounded pools here.
use std::{
    collections::{BTreeSet, HashSet},
    sync::LazyLock,
};

use caseless::Caseless;
use regex::Regex;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use super::{
    excerpt::{STOPWORDS, stem, terms},
    lexical::{fold, identity, references},
};

pub(super) struct Candidate {
    pub(super) id: Uuid,
    pub(super) context_bonus: f64,
    pub(super) title: String,
    pub(super) content_hash: String,
    pub(super) lexical_score: Option<f64>,
    pub(super) lexical_excerpt: Option<String>,
    pub(super) distance: Option<f64>,
    pub(super) passage: Option<String>,
    pub(super) embedding: Option<Vec<f32>>,
}

// Match at most two explicit, contiguous capitalized names. Repeated names
// contribute one facet, adjacent names separated by punctuation stay distinct.
pub(super) fn names(query: &str, inflected: bool) -> Vec<Vec<String>> {
    entity_groups(query, inflected, 2)
}

pub(super) fn entity_groups(query: &str, inflected: bool, limit: usize) -> Vec<Vec<String>> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").unwrap());
    const FILLER: &str = "avant autre before concerning concernant could donne find il je le la new on please regarding remind reprenons retrouve tiens yesterday hier unknown inconnu";
    let text: String = query.nfc().collect();
    let mut groups = Vec::new();
    let mut pending = Vec::new();
    let mut end = 0;
    for word in WORD.find_iter(&text) {
        let value = word.as_str();
        let lower = fold(value);
        let name = value.starts_with(char::is_uppercase)
            && value.chars().all(char::is_alphabetic)
            && !STOPWORDS.contains(lower.as_str())
            && !FILLER.split_whitespace().any(|filler| filler == lower);
        let adjacent = end < word.start() && text[end..word.start()].trim().is_empty();
        if !pending.is_empty() && (!name || !adjacent || pending.len() == 4) {
            if !groups.contains(&pending) {
                groups.push(std::mem::take(&mut pending));
                if groups.len() == limit {
                    return groups;
                }
            }
            pending.clear();
        }
        if name {
            pending.push(if inflected { stem(&lower).to_owned() } else { lower });
        }
        end = word.end();
    }
    if !pending.is_empty() && !groups.contains(&pending) {
        groups.push(pending);
    }
    groups
}

fn one_edit(a: &str, b: &str) -> bool {
    let (a_len, b_len) = (a.chars().count(), b.chars().count());
    if a_len.min(b_len) < 6 || a_len.abs_diff(b_len) > 1 {
        return false;
    }
    if a_len == b_len {
        return a.chars().zip(b.chars()).filter(|(x, y)| x != y).take(2).count() <= 1;
    }
    let (short, long) = if a_len < b_len { (a, b) } else { (b, a) };
    let mut longer = long.chars();
    for (offset, ch) in short.char_indices() {
        if longer.next() != Some(ch) {
            return longer.as_str() == &short[offset..];
        }
    }
    true
}

fn fact_key(text: &str) -> Vec<String> {
    static FACT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"[+-]?\d+(?:[.,:/-]\d+)*|[\p{L}\p{N}]+|[?"«»“”]"#).unwrap());
    let text: String = text.chars().default_case_fold().nfc().collect();
    FACT.find_iter(&text).map(|m| m.as_str().to_owned()).collect()
}

struct Evidence {
    item: Candidate,
    title: String,
    body: Vec<String>,
    matched: Vec<usize>,
    entities: u8,
    identities: u8,
    exact: bool,
    similarity_terms: HashSet<String>,
    norm: f64,
    max_similarity: f64,
    coverage: f64,
    score: f64,
}

fn similarity(a: &Evidence, b: &Evidence) -> f64 {
    let common = a.similarity_terms.intersection(&b.similarity_terms).count();
    let union = a.similarity_terms.len() + b.similarity_terms.len() - common;
    let text = common as f64 / union.max(1) as f64;
    let (Some(left), Some(right)) = (&a.item.embedding, &b.item.embedding) else {
        return text;
    };
    if left.len() != right.len() || a.norm <= 0.0 || b.norm <= 0.0 {
        return text;
    }
    let dot: f64 = left
        .iter()
        .zip(right)
        .map(|(&l, &r)| f64::from(l) * f64::from(r))
        .sum();
    let cosine = (dot / (a.norm * b.norm)).clamp(0.0, 1.0);
    if cosine > 0.0 {
        0.75 * cosine + 0.25 * text
    } else {
        text
    }
}

/// Order every admitted source without a similarity cutoff. This stage uses
/// lexical, vector and explicit Topic evidence. Graph signals are separate.
pub(super) fn rank(
    query: &str,
    candidates: Vec<Candidate>,
    semantic_weight: f64,
    lexical_weight: f64,
    diversity_lambda: f64,
    limit: usize,
) -> Vec<(Uuid, f64)> {
    let words = terms(query);
    let groups = names(query, true);
    let named: Vec<_> = words
        .iter()
        .map(|word| groups.iter().any(|g| g.contains(word)))
        .collect();
    let mut counts = vec![0usize; words.len()];
    let mut refs = references(query);
    refs.extend(identity(query));
    let folded = fold(query.trim());
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    let mut remaining = Vec::new();
    for item in candidates {
        if let Some(value) = item.lexical_score.filter(|v| v.is_finite()) {
            low = low.min(value);
            high = high.max(value);
        }
        let excerpt = item.lexical_excerpt.as_deref().unwrap_or_default();
        let passage = item.passage.as_deref().unwrap_or(excerpt);
        let body = if excerpt == passage {
            passage.to_owned()
        } else {
            format!("{excerpt}\n{passage}")
        };
        let text = format!("{} {body}", item.title);
        let present: BTreeSet<_> = terms(&text).into_iter().collect();
        let mut matched = Vec::new();
        for (i, word) in words.iter().enumerate() {
            if present.contains(word) {
                counts[i] += 1;
                matched.push(i);
            } else if word.chars().count() >= 6
                && word.chars().all(char::is_alphabetic)
                && present
                    .iter()
                    .any(|token| token.chars().all(char::is_alphabetic) && one_edit(word, token))
            {
                matched.push(i);
            }
        }
        let mut entities = 0;
        let mut identities = 0;
        if !groups.is_empty() {
            let normalized = fold(&text);
            let tokens: Vec<_> = normalized
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|s| !s.is_empty() && !STOPWORDS.contains(*s))
                .map(stem)
                .collect();
            let title_terms = terms(&item.title);
            let unique_name = names(&item.title, true).len() == 1;
            for (index, group) in groups.iter().enumerate() {
                if tokens.windows(group.len()).any(|part| part == group.as_slice()) {
                    entities |= 1 << index;
                }
                if unique_name && title_terms.starts_with(group) {
                    identities |= 1 << index;
                }
            }
        }
        let title = fold(&item.title);
        let exact = refs.contains(&item.id) || folded == title.trim();
        let similarity_terms = format!("{} {passage}", item.title)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| s.chars().count() >= 3)
            .map(|s| s.chars().default_case_fold().collect())
            .collect();
        let norm = item
            .embedding
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|&v| f64::from(v).powi(2))
            .sum::<f64>()
            .sqrt();
        remaining.push(Evidence {
            item,
            title,
            body: fact_key(&body),
            matched,
            entities,
            identities,
            exact,
            similarity_terms,
            norm,
            max_similarity: 0.0,
            coverage: 0.0,
            score: 0.0,
        });
    }

    let mut weights: Vec<f64> = counts
        .iter()
        .zip(&named)
        .map(|(&count, &name)| {
            let rarity = 1.0 + ((remaining.len() + 1) as f64 / (count + 1) as f64).ln();
            if name { 2.0 * rarity } else { rarity }
        })
        .collect();
    let total = weights.iter().sum::<f64>().max(1.0);
    for weight in &mut weights {
        *weight /= total;
    }
    let share = if semantic_weight + lexical_weight > 0.0 {
        semantic_weight / (semantic_weight + lexical_weight)
    } else {
        0.5
    };
    for entry in &mut remaining {
        entry.coverage = entry.matched.iter().map(|&i| weights[i]).sum();
        let lexical = entry
            .item
            .lexical_score
            .filter(|v| v.is_finite())
            .map_or(0.0, |v| if high > low { (v - low) / (high - low) } else { 1.0 });
        let semantic = entry
            .item
            .distance
            .filter(|v| v.is_finite())
            .map_or(0.0, |d| (1.0 - d).clamp(0.0, 1.0));
        entry.score = (entry.coverage + 0.30 * (share * semantic + (1.0 - share) * lexical)
            + 0.03 * entry.item.context_bonus) / 1.33;
    }

    let mut covered = vec![false; words.len()];
    let mut covered_entities = 0u8;
    let mut covered_identities = 0u8;
    let mut facts = HashSet::new();
    let mut selected = Vec::new();
    while selected.len() < limit && !remaining.is_empty() {
        let (index, _, score, _) = remaining
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let mut score = (entry.score - diversity_lambda.min(0.05) * entry.max_similarity).max(0.0);
                let repeated = !entry.exact && facts.contains(&entry.body);
                if !selected.is_empty() {
                    score += 0.10
                        * entry
                            .matched
                            .iter()
                            .filter(|&&i| !covered[i])
                            .map(|&i| weights[i])
                            .sum::<f64>();
                    if repeated {
                        score = (score - 0.20).max(0.0);
                    }
                }
                let entities = if (covered_entities.count_ones() as usize) < groups.len() {
                    (entry.entities & !covered_entities).count_ones()
                } else {
                    u32::from(entry.entities != 0 && selected.len() < 2)
                };
                let novel = !selected.is_empty()
                    && entry.entities != 0
                    && entry.matched.iter().any(|&i| !covered[i] && !named[i]);
                let priority = (
                    entry.exact,
                    entities,
                    (entry.identities & !covered_identities).count_ones(),
                    novel,
                    !repeated,
                    entry.coverage >= 0.65,
                );
                (index, priority, score, entry.item.id)
            })
            .max_by(|a, b| {
                a.1.cmp(&b.1)
                    .then_with(|| a.2.total_cmp(&b.2))
                    .then(a.3.cmp(&b.3))
            })
            .expect("non-empty evidence");
        let winner = remaining.swap_remove(index);
        selected.push((winner.item.id, score.min(1.0)));
        for &i in &winner.matched {
            covered[i] = true;
        }
        covered_entities |= winner.entities;
        covered_identities |= winner.identities;
        // Update each pair at most once without retaining a quadratic cache.
        remaining.retain_mut(|other| {
            if !other.exact
                && other.title == winner.title
                && other.item.content_hash == winner.item.content_hash
            {
                return false;
            }
            if diversity_lambda > 0.0 {
                other.max_similarity = other.max_similarity.max(similarity(other, &winner));
            }
            true
        });
        if !winner.body.is_empty() {
            facts.insert(winner.body);
        }
    }
    selected
}

#[cfg(test)]
#[path = "../tests/browse/ranking/mod.rs"]
mod tests;
