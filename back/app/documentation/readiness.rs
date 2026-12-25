//! Offline corpus checks and a bounded transactional index refresh for operators.

use std::{error::Error, future::Future, path::PathBuf, time::Duration};

use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};

use super::{
    corpus::{Corpus, SourceError, load},
    search::{EmbeddingQuery, SearchFilters, index_status, prune_retired, search, synchronize},
};

const LANGUAGES: [&str; 2] = ["fr", "en"];
const REQUIRED_SOURCES: [&str; 5] = [
    "README.md",
    "features.md",
    "user/navigation.md",
    "architecture/generated/navigation.md",
    "architecture/generated/navigation.json",
];
const REFRESH_TIMEOUT: Duration = Duration::from_secs(120);

fn content_revision(corpus: &Corpus) -> String {
    let mut digest = Sha256::new_with_prefix(b"galaris-documentation-content-v1");
    for page in &corpus.pages {
        digest.update(format!(
            "\0{}\0{}\0{}",
            page.path, page.status, page.checksum
        ));
    }
    hex::encode(digest.finalize())
}

pub(crate) fn check_corpus(
    corpus: &Corpus,
    expected_revision: Option<&str>,
) -> Result<String, SourceError> {
    let revision = content_revision(corpus);
    if expected_revision.is_some_and(|expected| expected != revision) {
        return Err(SourceError::Invalid("The running documentation differs from the prepared sources. Run make update to refresh images/mounts.".to_owned()));
    }
    for language in LANGUAGES {
        for path in REQUIRED_SOURCES {
            let path = format!("docs/{language}/{path}");
            let page = corpus.page_at(&path).map_err(|_| {
                SourceError::Invalid(format!("Missing documentation entrypoint: {path}"))
            })?;
            if page.content().trim().is_empty() {
                return Err(SourceError::Invalid(format!(
                    "Empty documentation entrypoint: {path}"
                )));
            }
        }
    }
    let localized = |prefix| {
        corpus
            .pages
            .iter()
            .filter_map(|page| page.path.strip_prefix(prefix))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let english = localized("docs/en/");
    let french = localized("docs/fr/");
    if english != french {
        let missing: Vec<_> = english
            .symmetric_difference(&french)
            .take(20)
            .copied()
            .collect();
        return Err(SourceError::Invalid(format!(
            "Missing French/English documentation counterparts: {}",
            missing.join(", ")
        )));
    }
    Ok(revision)
}

#[derive(Debug, Serialize)]
pub(super) struct DocumentationReady {
    pub content_revision: String,
    pub corpus_revision: String,
    pub build_version: String,
    pub pages: usize,
    pub indexed_passages: usize,
    pub removed_passages: u64,
    pub checked_languages: [&'static str; 2],
}

/// A maintainer can refresh the text index with no model, connection or agent grants.
/// The caller commits if the packaged sources still match the prepared fingerprint.
pub(super) async fn refresh_and_check(
    corpus: &Corpus,
    expected_revision: Option<&str>,
    db: &mut PgConnection,
) -> Result<DocumentationReady, Box<dyn Error + Send + Sync>> {
    let revision = check_corpus(corpus, expected_revision)?;
    eprintln!(
        "Documentation: checking {} passages against the installed index...",
        corpus.passage_count()
    );
    let removed_passages = prune_retired(corpus, db).await?;
    eprintln!("Documentation: {removed_passages} retired passages, indexing missing passages...");
    synchronize(corpus, db).await?;
    eprintln!("Documentation: verifying French and English search results...");
    for language in LANGUAGES {
        let page = corpus.page_at(&format!("docs/{language}/user/navigation.md"))?;
        let result = search(
            corpus,
            &page.title,
            SearchFilters {
                language,
                path_prefix: &page.path,
                limit: 1,
                ..SearchFilters::default()
            },
            EmbeddingQuery::Disabled,
            db,
        )
        .await?;
        let Some(hit) = result.hits.first().filter(|hit| hit.uri == page.uri()) else {
            return Err(format!("Navigation guide is not searchable: {}", page.path).into());
        };
        if hit.checksum != page.checksum || page.read(hit.offset, hit.max_chars).trim().is_empty() {
            return Err(format!("Navigation search/read mismatch: {}", page.path).into());
        }
    }
    if index_status(corpus, None, db).await?.indexed_passages != corpus.passage_count() as i64 {
        return Err("The current documentation lexical index is incomplete.".into());
    }
    Ok(DocumentationReady {
        content_revision: revision,
        corpus_revision: corpus.revision.clone(),
        build_version: corpus.build_version.clone(),
        pages: corpus.pages.len(),
        indexed_passages: corpus.passage_count(),
        removed_passages,
        checked_languages: LANGUAGES,
    })
}

fn retryable(error: &(dyn Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(sqlx::Error::Database(error)) = error.downcast_ref::<sqlx::Error>() {
            return matches!(error.code().as_deref(), Some("55P03" | "40P01"));
        }
        current = error.source();
    }
    false
}

async fn load_async(root: Option<PathBuf>) -> Result<Corpus, Box<dyn Error + Send + Sync>> {
    Ok(tokio::task::spawn_blocking(move || load(root.as_deref())).await??)
}

async fn refresh(
    pool: &PgPool,
    expected: Option<&str>,
) -> Result<DocumentationReady, Box<dyn Error + Send + Sync>> {
    refresh_with(pool, expected, REFRESH_TIMEOUT, || load_async(None)).await
}

async fn refresh_with<Load, Loading>(
    pool: &PgPool,
    expected: Option<&str>,
    budget: Duration,
    load_corpus: Load,
) -> Result<DocumentationReady, Box<dyn Error + Send + Sync>>
where
    Load: Fn() -> Loading,
    Loading: Future<Output = Result<Corpus, Box<dyn Error + Send + Sync>>>,
{
    tokio::time::timeout(budget, async {
        let corpus = load_corpus().await?;
        loop {
            let outcome = async {
                let mut transaction = pool.begin().await?;
                let result = refresh_and_check(&corpus, expected, &mut transaction).await?;
                check_corpus(&load_corpus().await?, Some(&result.content_revision))?;
                transaction.commit().await?;
                Ok::<_, Box<dyn Error + Send + Sync>>(result)
            }
            .await;
            match outcome {
                Err(error) if retryable(error.as_ref()) => {
                    eprintln!("Documentation index is locked by another transaction; retrying...");
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .map_err(|_| {
        format!(
            "Documentation refresh exceeded {} seconds.",
            budget.as_secs()
        )
    })?
}

/// Accepts arguments following `documentation`. Pass no pool for `check` and
/// `revision` so those commands are safe before application settings are read.
pub(crate) async fn command(
    arguments: &[String],
    pool: Option<&PgPool>,
) -> Result<String, Box<dyn Error + Send + Sync>> {
    const USAGE: &str = "Usage: galaris-backend documentation check|revision|refresh [--root DIR] [--expected-revision REV]";
    let Some((operation, options)) = arguments.split_first() else {
        return Err(USAGE.into());
    };
    if !matches!(operation.as_str(), "check" | "revision" | "refresh") {
        return Err(USAGE.into());
    }
    let mut options = options.iter().map(String::as_str);
    let mut root = None;
    let mut expected = None;
    while let Some(option) = options.next() {
        let value = options.next().ok_or(USAGE)?;
        match option {
            "--root" if root.is_none() => root = Some(PathBuf::from(value)),
            "--expected-revision" if expected.is_none() => expected = Some(value),
            _ => return Err(USAGE.into()),
        }
    }
    if operation == "refresh" {
        if root.is_some() {
            return Err(
                "refresh always checks the running container's corpus; --root is not allowed"
                    .into(),
            );
        }
        let pool =
            pool.ok_or("A database is required to refresh the running documentation index.")?;
        return Ok(serde_json::to_string(&refresh(pool, expected).await?)?);
    }
    let corpus = load_async(root).await?;
    let revision = check_corpus(&corpus, expected)?;
    if operation == "revision" {
        Ok(revision)
    } else {
        Ok(serde_json::to_string(
            &json!({"content_revision": revision, "pages": corpus.pages.len(), "passages": corpus.passage_count()}),
        )?)
    }
}

#[cfg(test)]
mod tests;
