//! Read-only documentation views. Exposing transports check their live grants
//! before calling this facade and accept only canonical documentation URIs.

use std::collections::BTreeMap;

use serde::Serialize;
use sqlx::PgConnection;

use super::{
    corpus::{Corpus, Page, SourceError},
    search::{IndexStatus, SearchError, index_status},
};

pub(crate) const ROOT_URI: &str = "galaris://documentation/";
const ENTRYPOINTS: [&str; 8] = [
    "docs/en/README.md",
    "docs/en/features.md",
    "docs/en/user/navigation.md",
    "docs/en/architecture/generated/navigation.md",
    "docs/fr/README.md",
    "docs/fr/features.md",
    "docs/fr/user/navigation.md",
    "docs/fr/architecture/generated/navigation.md",
];

#[derive(Serialize)]
pub(crate) struct Catalogue<'a> {
    pub uri: &'static str,
    pub corpus_revision: &'a str,
    pub build_version: &'a str,
    pub pages: usize,
    pub passages: usize,
    pub languages: BTreeMap<&'a str, usize>,
    pub domains: BTreeMap<&'a str, usize>,
    pub source_kinds: BTreeMap<&'static str, usize>,
    pub index: IndexStatus,
    pub entrypoints: Vec<String>,
    pub read_access: &'static str,
    pub offset_unit: &'static str,
    pub guidance: &'static str,
}

pub(crate) async fn catalogue<'a>(
    corpus: &'a Corpus,
    model_key: Option<&str>,
    db: &mut PgConnection,
) -> Result<Catalogue<'a>, SearchError> {
    let mut languages = BTreeMap::new();
    let mut domains = BTreeMap::new();
    let mut source_kinds = BTreeMap::new();
    let mut entrypoints = Vec::new();
    for page in &corpus.pages {
        *languages.entry(page.language.as_str()).or_insert(0) += 1;
        *domains.entry(page.domain.as_str()).or_insert(0) += 1;
        *source_kinds.entry(page.kind).or_insert(0) += 1;
        if ENTRYPOINTS.contains(&page.path.as_str()) {
            entrypoints.push(page.uri());
        }
    }
    Ok(Catalogue {
        uri: ROOT_URI,
        corpus_revision: &corpus.revision,
        build_version: &corpus.build_version,
        pages: corpus.pages.len(),
        passages: corpus.passage_count(),
        languages,
        domains,
        source_kinds,
        index: index_status(corpus, model_key, db).await?,
        entrypoints,
        read_access: "documentation_catalog",
        offset_unit: "character",
        guidance: "Search first, then file_read the returned URI and offset. Plans describe intent, not delivered behavior. Documentation does not establish the user's permissions or the installation's configuration.",
    })
}

#[derive(Serialize)]
pub(crate) struct PageMetadata<'a> {
    pub title: &'a str,
    pub language: &'a str,
    pub domain: &'a str,
    pub kind: &'static str,
    pub status: &'a str,
    pub corpus_revision: &'a str,
    pub build_version: &'a str,
    pub path: &'a str,
}

#[derive(Serialize)]
pub(crate) struct PageInfo<'a> {
    pub uri: String,
    pub name: &'a str,
    pub media_type: &'static str,
    pub size: usize,
    pub checksum: &'a str,
    pub capabilities: [&'static str; 3],
    pub metadata: PageMetadata<'a>,
}

fn info<'a>(page: &'a Page, corpus: &'a Corpus) -> PageInfo<'a> {
    PageInfo {
        uri: page.uri(),
        name: page.path.rsplit('/').next().expect("Non-empty source path"),
        media_type: page.media_type(),
        size: page.content().len(),
        checksum: &page.checksum,
        capabilities: ["info", "read", "copy"],
        metadata: PageMetadata {
            title: &page.title,
            language: &page.language,
            domain: &page.domain,
            kind: page.kind,
            status: &page.status,
            corpus_revision: &corpus.revision,
            build_version: &corpus.build_version,
            path: &page.path,
        },
    }
}

pub(crate) fn page_info<'a>(corpus: &'a Corpus, path: &str) -> Result<PageInfo<'a>, SourceError> {
    Ok(info(corpus.page_at(path)?, corpus))
}

#[derive(Serialize)]
pub(crate) struct PageList<'a> {
    pub entries: Vec<PageInfo<'a>>,
    pub truncated: bool,
    pub next_cursor: Option<String>,
}

pub(crate) fn page_list<'a>(
    corpus: &'a Corpus,
    collection_prefix: &str,
    max_entries: usize,
    cursor: Option<&str>,
) -> Result<PageList<'a>, SourceError> {
    let prefix = format!("{collection_prefix}/");
    let in_collection =
        |page: &&Page| collection_prefix.is_empty() || page.path.starts_with(&prefix);
    let pages = corpus
        .pages
        .iter()
        .filter(in_collection)
        .collect::<Vec<_>>();
    if pages.is_empty() && !collection_prefix.is_empty() {
        return Err(SourceError::Missing);
    }
    let position = if let Some(cursor) = cursor.filter(|cursor| !cursor.is_empty()) {
        cursor
            .split_once(':')
            .and_then(|(revision, position)| {
                (revision == corpus.revision
                    && !position.is_empty()
                    && position.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| position.parse::<usize>().unwrap_or(usize::MAX))
            })
            .ok_or_else(|| {
                SourceError::Invalid(
                    "Documentation changed or cursor is invalid; list the collection again."
                        .to_owned(),
                )
            })?
    } else {
        0
    };
    let end = position.saturating_add(max_entries.clamp(1, 500));
    let truncated = end < pages.len();
    Ok(PageList {
        entries: pages
            .into_iter()
            .skip(position)
            .take(max_entries.clamp(1, 500))
            .map(|page| info(page, corpus))
            .collect(),
        truncated,
        next_cursor: truncated.then(|| format!("{}:{end}", corpus.revision)),
    })
}

#[derive(Serialize)]
pub(crate) struct PageRead<'a> {
    pub uri: String,
    pub content: &'a str,
    pub media_type: &'static str,
    pub start: usize,
    pub end: usize,
    pub total: usize,
    pub next_offset: Option<usize>,
    pub checksum: &'a str,
    pub corpus_revision: &'a str,
    pub build_version: &'a str,
    pub offset_unit: &'static str,
}

pub(crate) fn read_page<'a>(
    corpus: &'a Corpus,
    path: &str,
    offset: usize,
    max_chars: usize,
) -> Result<PageRead<'a>, SourceError> {
    let page = corpus.page_at(path)?;
    let total = page.content().chars().count();
    let start = offset.min(total);
    let content = page.read(start, max_chars);
    let end = start + content.chars().count();
    Ok(PageRead {
        uri: page.uri(),
        content,
        media_type: page.media_type(),
        start,
        end,
        total,
        next_offset: (end < total).then_some(end),
        checksum: &page.checksum,
        corpus_revision: &corpus.revision,
        build_version: &corpus.build_version,
        offset_unit: "character",
    })
}
