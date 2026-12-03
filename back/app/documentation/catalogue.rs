//! Read-only catalogue of the shipped corpus and its current index coverage.

use galaris_database::{PgConnection, Row, query};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::{Corpus, Error};

pub const ROOT_URI: &str = "galaris://documentation/";

const ENTRYPOINTS: &[&str] = &[
    "docs/fr/README.md",
    "docs/en/README.md",
    "docs/fr/features.md",
    "docs/en/features.md",
    "docs/fr/user/navigation.md",
    "docs/en/user/navigation.md",
    "docs/fr/architecture/generated/navigation.md",
    "docs/en/architecture/generated/navigation.md",
];

fn counts<'a>(entries: impl Iterator<Item = &'a str>) -> BTreeMap<&'a str, usize> {
    let mut result = BTreeMap::new();
    for entry in entries {
        *result.entry(entry).or_default() += 1;
    }
    result
}

/// No index refresh, embedding request or credential is needed to describe
/// the corpus. The caller supplies and revalidates the live read authority.
pub async fn catalogue(
    db: &mut PgConnection,
    corpus: &Corpus,
    model_key: Option<&str>,
) -> Result<Value, Error> {
    let keys = corpus
        .passages
        .iter()
        .map(|passage| passage.fingerprint.as_str())
        .collect::<Vec<_>>();
    let index = query(
        "SELECT count(*) AS indexed,
           count(*) FILTER (WHERE model_key=$2 AND embedding IS NOT NULL) AS embedded
         FROM public.documentation_passages WHERE fingerprint=ANY($1::text[])",
    )
    .bind(keys)
    .bind(model_key)
    .try_map(|row| {
        Ok((
            row.try_get::<i64, _>("indexed")?,
            row.try_get::<i64, _>("embedded")?,
        ))
    })
    .fetch_one(db)
    .await
    .map_err(|error| Error::Database("read documentation index status", error))?;
    let entrypoints = corpus
        .pages
        .iter()
        .filter(|page| ENTRYPOINTS.contains(&page.path.as_str()))
        .map(|page| page.uri())
        .collect::<Vec<_>>();
    Ok(json!({
        "uri": ROOT_URI, "corpus_revision": corpus.revision, "build_version": corpus.build_version,
        "pages": corpus.pages.len(), "passages": corpus.passages.len(),
        "languages": counts(corpus.pages.iter().map(|page| page.language.as_str())),
        "domains": counts(corpus.pages.iter().map(|page| page.domain.as_str())),
        "source_kinds": counts(corpus.pages.iter().map(|page| page.kind)),
        "index": {"total_passages": corpus.passages.len(), "indexed_passages": index.0,
            "embedded_passages": index.1, "vector_model_configured": model_key.is_some()},
        "entrypoints": entrypoints, "read_access": "documentation_catalog", "offset_unit": "character",
        "guidance": concat!("Search first, then file_read the returned URI and offset. Plans describe intent, not delivered behavior. ",
            "Documentation does not establish the user's permissions or the installation's configuration."),
    }))
}
