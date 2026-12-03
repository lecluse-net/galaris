//! Search the current, manifest-authorized corpus with PostgreSQL rankings.

use galaris_database::{PgConnection, Postgres, Row, query as sql, query_scalar};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

use crate::{
    Corpus, Error, Passage, invalid,
    unicode::{casefold, space},
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub query: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub path_prefix: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub model_key: Option<String>,
    #[serde(default)]
    pub query_vector: Option<Vec<f32>>,
    #[serde(default)]
    pub degradation_reason: Option<String>,
}

fn default_limit() -> usize {
    10
}

impl Search {
    pub(crate) fn navigation(title: &str, language: &str, path: &str) -> Self {
        Self {
            query: title.into(),
            language: language.into(),
            domain: String::new(),
            kind: String::new(),
            path_prefix: path.into(),
            limit: 1,
            model_key: None,
            query_vector: None,
            degradation_reason: None,
        }
    }

    fn validate(&self, query: &str) -> Result<(), Error> {
        if query.is_empty() || query.chars().count() > 1000 {
            return Err(invalid(
                "A documentation query must contain 1 to 1000 characters.",
            ));
        }
        if !(1..=50).contains(&self.limit) {
            return Err(invalid(
                "Documentation search limit must be between 1 and 50.",
            ));
        }
        if !matches!(self.language.as_str(), "" | "fr" | "en" | "und")
            || !matches!(
                self.kind.as_str(),
                "" | "documentation" | "decision" | "plan"
            )
        {
            return Err(invalid(
                "Unsupported documentation language or source kind.",
            ));
        }
        if self.query_vector.as_ref().is_some_and(|vector| {
            vector.len() > 16_000 || vector.iter().any(|value| !value.is_finite())
        }) {
            return Err(invalid("Invalid documentation query vector."));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub uri: String,
    pub title: String,
    pub heading: String,
    pub language: String,
    pub domain: String,
    pub kind: &'static str,
    pub status: String,
    pub checksum: String,
    pub offset: usize,
    pub max_chars: usize,
    pub excerpt: String,
    pub score: f64,
}

#[derive(Debug, Serialize)]
pub struct SearchResult {
    pub corpus_revision: String,
    pub build_version: String,
    pub mode: &'static str,
    pub degradation_reason: Option<String>,
    // Historical public receipt counts compatible vector entries here.
    pub indexed_passages: usize,
    pub total_passages: usize,
    pub hits: Vec<SearchHit>,
}

const RANK_LEXICAL: &str = "
    SELECT fingerprint FROM public.documentation_passages
    WHERE fingerprint=ANY($1::text[]) AND search_vector @@ websearch_to_tsquery($2::regconfig,$3)
    ORDER BY ts_rank_cd(search_vector, websearch_to_tsquery($2::regconfig,$3)) DESC, fingerprint
    LIMIT 100";

async fn lexical(
    db: &mut PgConnection,
    keys: &[&str],
    configuration: &str,
    query: &str,
) -> Result<Vec<String>, Error> {
    query_scalar(RANK_LEXICAL)
        .bind(keys)
        .bind(configuration)
        .bind(query)
        .fetch_all(db)
        .await
        .map_err(|error| Error::Database("rank documentation lexically", error))
}

fn hit(corpus: &Corpus, passage: &Passage, score: f64, query: &str) -> SearchHit {
    let page = &corpus.pages[passage.page];
    let folded = casefold(passage.text(corpus));
    let start = folded
        .find(query)
        .map_or(0, |byte| folded[..byte].chars().count().saturating_sub(120));
    let excerpt = passage.text(corpus).chars().skip(start).take(700).collect();
    SearchHit {
        uri: page.uri(),
        title: page.title.clone(),
        heading: passage.heading.clone(),
        language: page.language.clone(),
        domain: page.domain.clone(),
        kind: page.kind,
        status: page.status.clone(),
        checksum: page.checksum.clone(),
        offset: passage.start,
        max_chars: passage.end - passage.start,
        excerpt,
        score,
    }
}

pub async fn search(
    db: &mut PgConnection,
    corpus: &Corpus,
    options: &Search,
) -> Result<SearchResult, Error> {
    search_with_exact_matches(db, corpus, options, false).await
}

pub(crate) async fn search_for_readiness(
    db: &mut PgConnection,
    corpus: &Corpus,
    options: &Search,
) -> Result<SearchResult, Error> {
    search_with_exact_matches(db, corpus, options, true).await
}

async fn search_with_exact_matches(
    db: &mut PgConnection,
    corpus: &Corpus,
    options: &Search,
    require_exact_matches_indexed: bool,
) -> Result<SearchResult, Error> {
    let query = options.query.trim_matches(space);
    options.validate(query)?;
    let passages = corpus
        .passages
        .iter()
        .filter(|passage| {
            let page = &corpus.pages[passage.page];
            (options.language.is_empty()
                || page.language == options.language
                || page.language == "und")
                && (options.domain.is_empty() || page.domain == options.domain)
                && (options.kind.is_empty() || page.kind == options.kind)
                && page.path.starts_with(&options.path_prefix)
        })
        .map(|passage| (passage.fingerprint.as_str(), passage))
        .collect::<HashMap<_, _>>();
    let keys = passages.keys().copied().collect::<Vec<_>>();
    let configuration = match options.language.as_str() {
        "fr" => "french",
        "en" => "english",
        _ => "simple",
    };
    let mut ranked_lexical = lexical(db, &keys, configuration, query).await?;
    if ranked_lexical.is_empty() {
        static TERMS: OnceLock<Regex> = OnceLock::new();
        let terms = TERMS
            .get_or_init(|| Regex::new(r"[\p{L}\p{N}_]+").expect("fixed word expression"))
            .find_iter(query)
            .take(32)
            .map(|term| term.as_str())
            .collect::<Vec<_>>();
        if !terms.is_empty() {
            ranked_lexical = lexical(db, &keys, configuration, &terms.join(" OR ")).await?;
        }
    }

    let folded_query = casefold(query);
    let mut exact = passages
        .iter()
        .filter_map(|(&key, &passage)| {
            let page = &corpus.pages[passage.page];
            casefold(&format!(
                "{}\n{}\n{}",
                page.title,
                passage.heading,
                passage.text(corpus)
            ))
            .contains(&folded_query)
            .then_some((
                page.kind != "documentation",
                page.path.as_str(),
                passage.start,
                key,
            ))
        })
        .collect::<Vec<_>>();
    exact.sort_unstable();
    let exact = exact
        .into_iter()
        .map(|(_, _, _, key)| key)
        .collect::<Vec<_>>();
    // Interactive exact matches come from the same authoritative corpus as
    // file_read, even during index refresh. The installation gate still has
    // to prove that PostgreSQL actually contains the required sources.
    let available: Option<HashSet<String>> = if require_exact_matches_indexed && !exact.is_empty() {
        Some(query_scalar::<_, String>("SELECT fingerprint FROM public.documentation_passages WHERE fingerprint=ANY($1::text[])")
            .bind(&exact).fetch_all(&mut *db).await
            .map_err(|error| Error::Database("verify exact documentation matches", error))?.into_iter().collect())
    } else {
        None
    };
    let exact = exact
        .into_iter()
        .filter(|key| {
            available
                .as_ref()
                .is_none_or(|indexed| indexed.contains(*key))
        })
        .take(100)
        .collect::<Vec<_>>();

    let mut semantic = Vec::new();
    let mut coverage = 0;
    let mut degradation = options.degradation_reason.clone();
    if let Some((key, vector)) = options
        .model_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .zip(
            options
                .query_vector
                .as_ref()
                .filter(|vector| !vector.is_empty()),
        )
    {
        let dimensions = i32::try_from(vector.len())
            .map_err(|_| invalid("Invalid documentation query vector."))?;
        let supplied = format!(
            "[{}]",
            vector
                .iter()
                .map(f32::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        let ranked: Vec<(String, i64)> = sql::<Postgres>(
            "SELECT fingerprint, count(*) OVER() FROM public.documentation_passages
             WHERE fingerprint=ANY($1::text[]) AND model_key=$2 AND dimensions=$3 AND embedding IS NOT NULL
             ORDER BY embedding <=> $4::text::public.vector, fingerprint LIMIT 100"
        ).bind(&keys).bind(key).bind(dimensions).bind(supplied)
            .try_map(|row| Ok((row.try_get(0)?, row.try_get(1)?)))
            .fetch_all(&mut *db).await
            .map_err(|error| Error::Database("rank compatible documentation embeddings", error))?;
        coverage = ranked
            .first()
            .map_or(0, |(_, count)| usize::try_from(*count).unwrap_or(0));
        if coverage < keys.len() {
            degradation = Some("semantic_index_incomplete".into());
        }
        semantic = ranked.into_iter().map(|(key, _)| key).collect();
    } else if degradation.is_none() {
        degradation = Some("no_vector_model".into());
    }

    let mut scores = HashMap::new();
    for (ranking, weight) in [
        (
            ranked_lexical
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            1.0,
        ),
        (exact, 1.5),
        (semantic.iter().map(String::as_str).collect(), 1.0),
    ] {
        for (index, key) in ranking.into_iter().enumerate() {
            *scores.entry(key).or_insert(0.0) += weight / (61 + index) as f64;
        }
    }
    let mut scores = scores
        .into_iter()
        .map(|(key, mut score)| {
            let passage = passages[key];
            let page = &corpus.pages[passage.page];
            if options.kind.is_empty() {
                score *= match page.kind {
                    "plan" => 0.5,
                    "decision" => 0.85,
                    _ => 1.0,
                };
            }
            (passage, score)
        })
        .collect::<Vec<_>>();
    scores.sort_unstable_by(|(left, a), (right, b)| {
        b.total_cmp(a)
            .then_with(|| {
                corpus.pages[left.page]
                    .path
                    .cmp(&corpus.pages[right.page].path)
            })
            .then_with(|| left.start.cmp(&right.start))
    });

    let mut translations: HashMap<String, &str> = HashMap::new();
    let mut page_counts = HashMap::new();
    let mut hits = Vec::new();
    for (passage, score) in scores {
        let page = &corpus.pages[passage.page];
        let translation_key = page
            .path
            .strip_prefix("docs/fr/")
            .or_else(|| page.path.strip_prefix("docs/en/"))
            .map_or_else(|| page.path.clone(), |relative| format!("docs/{relative}"));
        let count = page_counts.entry(page.path.as_str()).or_insert(0);
        if *count >= 2
            || translations
                .get(&translation_key)
                .is_some_and(|language| *language != page.language)
        {
            continue;
        }
        translations.insert(translation_key, &page.language);
        *count += 1;
        hits.push(hit(corpus, passage, score, &folded_query));
        if hits.len() == options.limit {
            break;
        }
    }
    Ok(SearchResult {
        corpus_revision: corpus.revision.clone(),
        build_version: corpus.build_version.clone(),
        mode: if semantic.is_empty() {
            "lexical"
        } else {
            "hybrid"
        },
        degradation_reason: degradation,
        indexed_passages: coverage,
        total_passages: keys.len(),
        hits,
    })
}
