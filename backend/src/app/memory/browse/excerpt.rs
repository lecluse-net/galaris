//! Query-centred snippets, preserving the original spelling and character offsets.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};

use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{PageHit, lexical::fold};

const LIMIT: usize = 800;
pub(super) static STOPWORDS: LazyLock<BTreeSet<&str>> = LazyLock::new(|| {
    "
a au aux avec ce ces cet cette dans de des du elle elles en est et eux il ils je la le les leur leurs
ma mais me mes mon ne nos notre nous on ou par pas pour qu que quel quelle quels quelles qui quoi
sa se ses son sont sur ta te tes toi ton tu un une vos votre vous y d l s t c n j m
ai as avons avez ont etre avoir ete etait sont serait fait faire faut peut peux pouvez dois doit
comment pourquoi quand lors alors aussi tres plus moins bien merci bonjour maintenant encore
the a an and are as at be been by can could do does for from has have how i in is it its of on or
our that their there these this to was we were what when where which who why will with would you your
rappelle rappelez remind remember tell
    "
    .split_whitespace()
    .collect()
});

pub(in crate::app::memory) fn stem(word: &str) -> &str {
    if !word.chars().all(char::is_alphabetic) {
        return word;
    }
    let mut word = word;
    if word.chars().count() > 3 && !word.ends_with("ss") && !word.ends_with("us") {
        word = word.strip_suffix('s').unwrap_or(word);
    }
    if word.chars().count() > 5 {
        word = word.strip_suffix("er").unwrap_or(word);
    }
    if word.chars().count() > 4 {
        word.trim_end_matches('e')
    } else {
        word
    }
}

pub(in crate::app::memory) fn terms(query: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    let folded = fold(query);
    for word in folded.split(|c: char| !c.is_alphanumeric()) {
        if word.chars().count() > 1 && !STOPWORDS.contains(word) && seen.insert(stem(word)) {
            result.push(stem(word).to_owned());
        }
    }
    result
}

pub(in crate::app::memory) fn snippet(text: &str, terms: &[String]) -> String {
    let chars: Vec<_> = text.chars().collect();
    if chars.len() <= LIMIT {
        return text.to_owned();
    }
    let mut frequencies: BTreeMap<_, usize> = terms.iter().map(|t| (t.as_str(), 0)).collect();
    let mut starts = BTreeSet::new();
    let mut matches = 0;
    let mut position: usize = 0;
    for word in chars.split(|c| !c.is_alphanumeric()) {
        if !word.is_empty() {
            let normalized = fold(&word.iter().collect::<String>());
            if let Some(count) = frequencies.get_mut(stem(&normalized)) {
                *count += 1;
                if matches < 2000 {
                    starts.insert(position.saturating_sub(LIMIT / 4));
                    matches += 1;
                }
            }
        }
        position += word.len() + 1;
    }
    if starts.is_empty() {
        return format!("{}…", chars[..LIMIT - 1].iter().collect::<String>().trim_end());
    }
    let mut best = 0;
    let mut strength = -1.0;
    for start in starts {
        let window: String = chars[start..(start + LIMIT).min(chars.len())].iter().collect();
        let score: f64 = self::terms(&window)
            .iter()
            .filter_map(|word| frequencies.get(word.as_str()))
            .map(|&count| 1.0 / (1.0 + (count as f64).ln_1p()))
            .sum();
        if score > strength {
            best = start;
            strength = score;
        }
    }
    let end = (best + LIMIT - 2).min(chars.len());
    let body: String = chars[best..end].iter().collect();
    format!(
        "{}{}{}",
        if best > 0 { "…" } else { "" },
        body.trim(),
        if end < chars.len() { "…" } else { "" }
    )
}

/// Stream only long projections within the page's repeatable-read snapshot.
/// A canonical document and its legacy graph node can share the same UUID.
pub(super) async fn hydrate(
    db: &mut PgConnection,
    hits: &mut [PageHit],
    query: &str,
) -> Result<(), sqlx::Error> {
    let mut memory = Vec::new();
    let mut documents = Vec::new();
    let mut slots = BTreeMap::new();
    for (index, hit) in hits.iter().enumerate() {
        if hit.media_decision != 1 || !hit.long_text {
            continue;
        }
        slots.insert(hit.id, index);
        if hit.hit["item"]["node_kind"] == "document" {
            documents.push(hit.id);
        } else {
            memory.push(hit.id);
        }
    }
    if slots.is_empty() {
        return Ok(());
    }
    let terms = Arc::new(terms(query));
    if terms.is_empty() {
        return Ok(());
    }
    let mut rows = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, search_text FROM public.memory_items WHERE id = ANY($1)
         UNION ALL SELECT id, search_text FROM public.documents WHERE id = ANY($2)",
    )
    .bind(memory)
    .bind(documents)
    .fetch(db);
    while let Some((id, text)) = rows.try_next().await? {
        let terms = Arc::clone(&terms);
        let excerpt = tokio::task::spawn_blocking(move || snippet(&text, &terms))
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        hits[slots[&id]].hit["excerpt"] = Value::String(excerpt);
    }
    Ok(())
}
