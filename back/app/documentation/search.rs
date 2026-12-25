//! Bounded lexical and vector retrieval. PostgreSQL ranks manifest candidates only.

use std::{collections::HashMap, fmt, future::Future, sync::LazyLock};

use caseless::Caseless;
use regex::Regex;
use serde::Serialize;
use sqlx::PgConnection;

use super::corpus::{Corpus, Passage};

const MAX_VECTOR_DIMENSIONS: usize = 16_000;
const MAX_EMBEDDING_BATCH: usize = 200;
const RANK_LIMIT: usize = 100;
static QUERY_TERM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}_]+").unwrap());

#[derive(Debug)]
pub(crate) enum SearchError {
    Database(sqlx::Error),
    Invalid(&'static str),
    Provider,
}

impl fmt::Display for SearchError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(error) => fmt::Display::fmt(error, out),
            Self::Invalid(message) => out.write_str(message),
            Self::Provider => out.write_str("The documentation embedding provider is unavailable."),
        }
    }
}

impl std::error::Error for SearchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for SearchError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

pub(crate) async fn synchronize(corpus: &Corpus, db: &mut PgConnection) -> Result<(), SearchError> {
    // Ordinals refer to this immutable manifest. A complete index returns no
    // records instead of sending every 64-character fingerprint back to Rust.
    let missing: Vec<i64> = sqlx::query_scalar(
        "SELECT source.ordinal FROM unnest($1::text[]) WITH ORDINALITY AS source(key, ordinal)
         WHERE NOT EXISTS (
             SELECT FROM public.documentation_passages p WHERE p.fingerprint=source.key
         ) ORDER BY source.ordinal",
    )
    .bind(fingerprints(corpus))
    .fetch_all(&mut *db)
    .await?;
    for batch in missing.chunks(100) {
        let mut keys = Vec::with_capacity(batch.len());
        let mut titles = Vec::with_capacity(batch.len());
        let mut contents = Vec::with_capacity(batch.len());
        for &position in batch {
            let passage = &corpus.passages[(position - 1) as usize];
            let page = &corpus.pages[passage.page];
            keys.push(passage.fingerprint.as_str());
            titles.push(format!(
                "{}\n{}\n{}",
                page.title, passage.heading, page.path
            ));
            contents.push(passage.text(page));
        }
        sqlx::query(
            "INSERT INTO public.documentation_passages (fingerprint, title, content)
             SELECT * FROM unnest($1::text[], $2::text[], $3::text[])
             ON CONFLICT (fingerprint) DO NOTHING",
        )
        .bind(keys)
        .bind(titles)
        .bind(contents)
        .execute(&mut *db)
        .await?;
    }
    Ok(())
}

pub(super) async fn prune_retired(
    corpus: &Corpus,
    db: &mut PgConnection,
) -> Result<u64, SearchError> {
    let keys = fingerprints(corpus);
    if keys.is_empty() {
        return Err(SearchError::Invalid(
            "Cannot refresh the documentation index with an empty corpus.",
        ));
    }
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('galaris-documentation-refresh', 0))",
    )
    .execute(&mut *db)
    .await?;
    // Let PostgreSQL hash the manifest once, even with a generic prepared plan.
    // Comparing every stored row with the entire array can exhaust the refresh budget.
    Ok(sqlx::query(
        "DELETE FROM public.documentation_passages p
         WHERE NOT EXISTS (
             SELECT FROM unnest($1::text[]) AS current(key) WHERE current.key=p.fingerprint
         )",
    )
    .bind(keys)
    .execute(db)
    .await?
    .rows_affected())
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub(crate) struct IndexStatus {
    pub total_passages: usize,
    pub indexed_passages: i64,
    pub embedded_passages: i64,
    pub vector_model_configured: bool,
}

pub(crate) async fn index_status(
    corpus: &Corpus,
    model_key: Option<&str>,
    db: &mut PgConnection,
) -> Result<IndexStatus, SearchError> {
    let vector_model_configured = model_key.is_some();
    let model_key = model_key.filter(|key| !key.is_empty());
    let (indexed_passages, embedded_passages) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE model_key = $2 AND embedding IS NOT NULL)
         FROM public.documentation_passages WHERE fingerprint = ANY($1)",
    )
    .bind(fingerprints(corpus))
    .bind(model_key)
    .fetch_one(db)
    .await?;
    Ok(IndexStatus {
        total_passages: corpus.passage_count(),
        indexed_passages,
        embedded_passages,
        vector_model_configured,
    })
}

fn fingerprints(corpus: &Corpus) -> Vec<&str> {
    corpus
        .passages
        .iter()
        .map(|passage| passage.fingerprint.as_str())
        .collect()
}

/// A provider call obtains no write locks. The caller serializes background
/// model batches by the shared advisory lock; refresh can proceed independently.
pub(crate) async fn index_embeddings<EmbeddingProvider, EmbeddingFuture>(
    corpus: &Corpus,
    model_key: &str,
    batch_size: usize,
    db: &mut PgConnection,
    embed: EmbeddingProvider,
) -> Result<u64, SearchError>
where
    EmbeddingProvider: FnOnce(Vec<String>) -> EmbeddingFuture,
    EmbeddingFuture: Future<Output = Result<Vec<Vec<f32>>, SearchError>>,
{
    if model_key.is_empty()
        || model_key.chars().count() > 64
        || !(1..=MAX_EMBEDDING_BATCH).contains(&batch_size)
    {
        return Err(SearchError::Invalid(
            "Invalid documentation embedding model key or batch size.",
        ));
    }
    let rows: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
        "SELECT id, title, content, model_key FROM public.documentation_passages
         WHERE fingerprint = ANY($1) AND (model_key IS DISTINCT FROM $2 OR embedding IS NULL)
         ORDER BY id LIMIT $3",
    )
    .bind(fingerprints(corpus))
    .bind(model_key)
    .bind(batch_size as i64)
    .fetch_all(&mut *db)
    .await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let vectors = embed(
        rows.iter()
            .map(|(_, title, content, _)| format!("{title}\n\n{content}"))
            .collect(),
    )
    .await?;
    let dimensions = vectors.first().map_or(0, Vec::len);
    if vectors.len() != rows.len()
        || !(1..=MAX_VECTOR_DIMENSIONS).contains(&dimensions)
        || vectors.iter().any(|vector| {
            vector.len() != dimensions || !vector.iter().all(|value| value.is_finite())
        })
    {
        return Err(SearchError::Invalid(
            "Invalid documentation embedding batch.",
        ));
    }
    let serialized = vectors
        .iter()
        .map(|vector| vector_text(vector))
        .collect::<Vec<_>>();
    let (ids, original): (Vec<_>, Vec<_>) = rows.into_iter()
        .map(|(id, _, _, model)| (id, model)).unzip();
    // A provider can finish after a refresh or a newer model batch. Only
    // publish a result for a surviving row still in the state we requested.
    let updated = sqlx::query(
        "WITH surviving AS MATERIALIZED (
           SELECT id,model_key,embedding IS NULL AS missing FROM public.documentation_passages
           WHERE id = ANY($1) ORDER BY id FOR UPDATE
         )
         UPDATE public.documentation_passages AS passage
            SET embedding = item.embedding::public.vector, model_key = $3, dimensions = $4
         FROM surviving JOIN unnest($1::bigint[], $2::text[], $5::text[]) AS item(id, embedding, previous) USING (id)
         WHERE passage.id = surviving.id AND surviving.model_key IS NOT DISTINCT FROM item.previous
           AND (surviving.model_key IS DISTINCT FROM $3 OR surviving.missing)",
    )
    .bind(ids)
    .bind(serialized)
    .bind(model_key)
    .bind(dimensions as i32)
    .bind(original)
    .execute(db)
    .await?;
    Ok(updated.rows_affected())
}

fn vector_text(vector: &[f32]) -> String {
    // Both text bindings are validated before casting to the pgvector type.
    format!(
        "[{}]",
        vector
            .iter()
            .map(f32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    )
}

#[derive(Clone, Copy)]
pub(crate) struct SearchFilters<'a> {
    pub language: &'a str,
    pub domain: &'a str,
    pub kind: &'a str,
    pub path_prefix: &'a str,
    pub limit: usize,
}

impl Default for SearchFilters<'_> {
    fn default() -> Self {
        Self {
            language: "",
            domain: "",
            kind: "",
            path_prefix: "",
            limit: 10,
        }
    }
}

pub(crate) enum EmbeddingQuery<'a> {
    Disabled,
    ProviderUnavailable,
    Vector {
        model_key: &'a str,
        value: &'a [f32],
    },
}

#[derive(Serialize, Debug)]
pub(crate) struct SearchHit {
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

#[derive(Serialize, Debug)]
pub(crate) struct SearchResult {
    pub corpus_revision: String,
    pub build_version: String,
    pub mode: &'static str,
    pub degradation_reason: Option<&'static str>,
    pub indexed_passages: i64,
    pub total_passages: usize,
    pub hits: Vec<SearchHit>,
}

pub(crate) fn validate_query<'a>(
    query: &'a str,
    filters: SearchFilters<'_>,
) -> Result<&'a str, SearchError> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 1000 || query.contains('\0') {
        return Err(SearchError::Invalid(
            "A documentation query must contain 1 to 1000 characters.",
        ));
    }
    if !(1..=50).contains(&filters.limit) {
        return Err(SearchError::Invalid(
            "Documentation search limit must be between 1 and 50.",
        ));
    }
    if !matches!(filters.language, "" | "fr" | "en" | "und")
        || !matches!(filters.kind, "" | "documentation" | "decision" | "plan")
    {
        return Err(SearchError::Invalid(
            "Unsupported documentation language or source kind.",
        ));
    }
    Ok(query)
}

pub(crate) async fn search(
    corpus: &Corpus,
    query: &str,
    filters: SearchFilters<'_>,
    embedding: EmbeddingQuery<'_>,
    db: &mut PgConnection,
) -> Result<SearchResult, SearchError> {
    let query = validate_query(query, filters)?;
    let eligible = corpus
        .passages
        .iter()
        .filter(|passage| {
            let page = &corpus.pages[passage.page];
            (filters.language.is_empty()
                || page.language == filters.language
                || page.language == "und")
                && (filters.domain.is_empty() || page.domain == filters.domain)
                && (filters.kind.is_empty() || page.kind == filters.kind)
                && page.path.starts_with(filters.path_prefix)
        })
        .collect::<Vec<_>>();
    let keys = eligible
        .iter()
        .map(|passage| passage.fingerprint.as_str())
        .collect::<Vec<_>>();
    let configuration = match filters.language {
        "fr" => "french",
        "en" => "english",
        _ => "simple",
    };
    let mut lexical = lexical_rank(&keys, configuration, query, db).await?;
    if lexical.is_empty() && !keys.is_empty() {
        let terms = QUERY_TERM
            .find_iter(query)
            .take(32)
            .map(|term| term.as_str())
            .collect::<Vec<_>>();
        if !terms.is_empty() {
            lexical = lexical_rank(&keys, configuration, &terms.join(" OR "), db).await?;
        }
    }
    let (semantic, coverage, reason) = match embedding {
        EmbeddingQuery::Vector { model_key, value }
            if !model_key.is_empty()
                && (1..=MAX_VECTOR_DIMENSIONS).contains(&value.len())
                && value.iter().all(|value| value.is_finite()) =>
        {
            let rows: Vec<(String, i64)> = sqlx::query_as(
                "SELECT fingerprint, count(*) OVER () FROM public.documentation_passages
                 WHERE fingerprint = ANY($1) AND model_key = $2 AND dimensions = $3 AND embedding IS NOT NULL
                 ORDER BY embedding <=> $4::text::public.vector, fingerprint LIMIT 100",
            )
            .bind(&keys)
            .bind(model_key)
            .bind(value.len() as i32)
            .bind(vector_text(value))
            .fetch_all(db)
            .await?;
            let coverage = rows.first().map_or(0, |row| row.1);
            let reason = (coverage < keys.len() as i64).then_some("semantic_index_incomplete");
            (
                rows.into_iter().map(|row| row.0).collect(),
                coverage,
                reason,
            )
        }
        EmbeddingQuery::ProviderUnavailable | EmbeddingQuery::Vector { .. } => {
            (vec![], 0, Some("semantic_provider_unavailable"))
        }
        EmbeddingQuery::Disabled => (vec![], 0, Some("no_vector_model")),
    };
    let hits = fuse(corpus, &eligible, query, filters, &lexical, &semantic);
    Ok(SearchResult {
        corpus_revision: corpus.revision.clone(),
        build_version: corpus.build_version.clone(),
        mode: if semantic.is_empty() {
            "lexical"
        } else {
            "hybrid"
        },
        degradation_reason: reason,
        indexed_passages: coverage,
        total_passages: keys.len(),
        hits,
    })
}

async fn lexical_rank(
    keys: &[&str],
    configuration: &str,
    query: &str,
    db: &mut PgConnection,
) -> Result<Vec<String>, sqlx::Error> {
    if keys.is_empty() {
        return Ok(vec![]);
    }
    sqlx::query_scalar(
        "WITH wanted AS (SELECT websearch_to_tsquery($1::text::regconfig, $2) AS query)
         SELECT fingerprint FROM public.documentation_passages, wanted
         WHERE fingerprint = ANY($3) AND search_vector @@ wanted.query
         ORDER BY ts_rank_cd(search_vector, wanted.query) DESC, fingerprint LIMIT 100",
    )
    .bind(configuration)
    .bind(query)
    .bind(keys)
    .fetch_all(db)
    .await
}

fn fuse(
    corpus: &Corpus,
    eligible: &[&Passage],
    query: &str,
    filters: SearchFilters<'_>,
    lexical: &[String],
    semantic: &[String],
) -> Vec<SearchHit> {
    let query = query.chars().default_case_fold().collect::<String>();
    let mut exact = eligible
        .iter()
        .copied()
        .filter(|passage| {
            let page = &corpus.pages[passage.page];
            format!(
                "{}\n{}\n{}",
                page.title,
                passage.heading,
                passage.text(page)
            )
            .chars()
            .default_case_fold()
            .collect::<String>()
            .contains(&query)
        })
        .collect::<Vec<_>>();
    exact.sort_unstable_by_key(|passage| {
        let page = &corpus.pages[passage.page];
        (
            page.kind != "documentation",
            page.path.as_str(),
            passage.start,
        )
    });
    let mut scores = HashMap::<&str, f64>::new();
    for (rank, key) in lexical.iter().enumerate() {
        *scores.entry(key).or_default() += 1.0 / (61 + rank) as f64;
    }
    for (rank, passage) in exact.iter().take(RANK_LIMIT).enumerate() {
        *scores.entry(&passage.fingerprint).or_default() += 1.5 / (61 + rank) as f64;
    }
    for (rank, key) in semantic.iter().enumerate() {
        *scores.entry(key).or_default() += 1.0 / (61 + rank) as f64;
    }
    let mut ranked = eligible
        .iter()
        .filter_map(|passage| {
            let page = &corpus.pages[passage.page];
            let score = *scores.get(passage.fingerprint.as_str())?;
            let weight = match (filters.kind, page.kind) {
                ("", "plan") => 0.5,
                ("", "decision") => 0.85,
                _ => 1.0,
            };
            Some((*passage, score * weight))
        })
        .collect::<Vec<_>>();
    ranked.sort_unstable_by(|(left, left_score), (right, right_score)| {
        right_score
            .total_cmp(left_score)
            .then_with(|| (left.page, left.start).cmp(&(right.page, right.start)))
    });
    let mut translations = HashMap::<(&str, &str), &str>::new();
    let mut page_counts = HashMap::<usize, usize>::new();
    let mut hits = Vec::new();
    for (passage, score) in ranked {
        let page = &corpus.pages[passage.page];
        // Drop the language, not the docs/ namespace. A guide and a project
        // plan with the same remaining path are two distinct sources.
        let translation_key = match page.path.strip_prefix("docs/") {
            Some(relative) => (
                "docs/",
                relative
                    .strip_prefix("fr/")
                    .or_else(|| relative.strip_prefix("en/"))
                    .unwrap_or(relative),
            ),
            None => ("", page.path.as_str()),
        };
        let count = page_counts.entry(passage.page).or_default();
        if *count >= 2
            || *translations
                .entry(translation_key)
                .or_insert(&page.language)
                != page.language
        {
            continue;
        }
        *count += 1;
        let text = passage.text(page);
        let folded = text.chars().default_case_fold().collect::<String>();
        let position = folded
            .find(&query)
            .map_or(0, |byte| folded[..byte].chars().count());
        let excerpt = text
            .chars()
            .skip(position.saturating_sub(120))
            .take(700)
            .collect();
        hits.push(SearchHit {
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
        });
        if hits.len() == filters.limit {
            break;
        }
    }
    hits
}
