//! Publish one complete index, with source and search/read checks before commit.

use galaris_database::{Acquire, PgConnection, Postgres, Row, Settings, query};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    Corpus, Error, Search,
    corpus::{identities, sha},
    invalid, load_corpus,
    search::search_for_readiness,
    unicode::space,
};

const LANGUAGES: [&str; 2] = ["fr", "en"];
const REQUIRED: [&str; 5] = [
    "README.md",
    "features.md",
    "user/navigation.md",
    "architecture/generated/navigation.md",
    "architecture/generated/navigation.json",
];

#[derive(Debug, Serialize)]
pub struct Check {
    pub content_revision: String,
    pub pages: usize,
    pub passages: usize,
}

#[derive(Debug, Serialize)]
pub struct Ready {
    pub content_revision: String,
    pub corpus_revision: String,
    pub build_version: String,
    pub pages: usize,
    pub indexed_passages: usize,
    pub removed_passages: u64,
    pub checked_languages: [&'static str; 2],
}

pub fn offline_check(root: &Path, expected: Option<&str>) -> Result<Check, Error> {
    let corpus = load_corpus(root)?;
    check(&corpus, expected)
}

fn check(corpus: &Corpus, expected: Option<&str>) -> Result<Check, Error> {
    let mut pages = corpus.pages.iter().collect::<Vec<_>>();
    pages.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let mut revision = Sha256::new();
    revision.update(b"galaris-documentation-content-v1");
    identities(pages, &mut revision);
    let revision = format!("{:x}", revision.finalize());
    if expected.is_some_and(|expected| expected != revision) {
        return Err(invalid(
            "The running documentation differs from the prepared sources. Run make update to refresh images/mounts.",
        ));
    }
    let mut localized = Vec::new();
    for language in LANGUAGES {
        for relative in REQUIRED {
            let path = format!("docs/{language}/{relative}");
            let page = corpus
                .page_at(&path)
                .ok_or_else(|| invalid(format!("Missing documentation entrypoint: {path}")))?;
            if page.content.trim_matches(space).is_empty() {
                return Err(invalid(format!("Empty documentation entrypoint: {path}")));
            }
        }
        let prefix = format!("docs/{language}/");
        localized.push(
            corpus
                .pages
                .iter()
                .filter_map(|page| page.path.strip_prefix(&prefix))
                .collect::<BTreeSet<_>>(),
        );
    }
    if localized[0] != localized[1] {
        let missing = localized[0]
            .symmetric_difference(&localized[1])
            .copied()
            .take(20)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(invalid(format!(
            "Missing French/English documentation counterparts: {missing}"
        )));
    }
    Ok(Check {
        content_revision: revision,
        pages: corpus.pages.len(),
        passages: corpus.passages.len(),
    })
}

type Stored = HashMap<String, (String, String)>;

async fn indexed(db: &mut PgConnection) -> Result<Stored, Error> {
    let rows: Vec<(String, String, String)> = query::<Postgres>(
        "SELECT fingerprint, encode(sha256(convert_to(title,'UTF8')),'hex'),
         encode(sha256(convert_to(content,'UTF8')),'hex') FROM public.documentation_passages",
    )
    .try_map(|row| Ok((row.try_get(0)?, row.try_get(1)?, row.try_get(2)?)))
    .fetch_all(db)
    .await
    .map_err(|error| Error::Database("verify published documentation passages", error))?;
    Ok(rows
        .into_iter()
        .map(|(key, title, content)| (key, (title, content)))
        .collect())
}

async fn publish(db: &mut PgConnection, corpus: &Corpus) -> Result<u64, Error> {
    if corpus.passages.is_empty() {
        return Err(invalid(
            "Cannot refresh the documentation index with an empty corpus.",
        ));
    }
    query("SELECT pg_advisory_xact_lock(hashtextextended('galaris-documentation-refresh',0))")
        .execute(&mut *db)
        .await
        .map_err(|error| Error::Database("lock documentation refresh", error))?;
    let keys = corpus
        .passages
        .iter()
        .map(|passage| passage.fingerprint.as_str())
        .collect::<Vec<_>>();
    let removed =
        query("DELETE FROM public.documentation_passages WHERE NOT fingerprint=ANY($1::text[])")
            .bind(&keys)
            .execute(&mut *db)
            .await
            .map_err(|error| Error::Database("retire old documentation passages", error))?
            .rows_affected();
    let previous = indexed(db).await?;
    let values = corpus
        .passages
        .iter()
        .map(|passage| {
            let title = passage.index_title(corpus);
            let content = passage.text(corpus);
            let expected = (sha(&title), sha(content));
            (passage.fingerprint.as_str(), title, content, expected)
        })
        .collect::<Vec<_>>();
    let missing = values
        .iter()
        .filter(|(key, _, _, expected)| previous.get(*key) != Some(expected))
        .collect::<Vec<_>>();
    for batch in missing.chunks(100) {
        let keys = batch.iter().map(|(key, _, _, _)| *key).collect::<Vec<_>>();
        let titles = batch
            .iter()
            .map(|(_, title, _, _)| title.as_str())
            .collect::<Vec<_>>();
        let texts = batch
            .iter()
            .map(|(_, _, content, _)| *content)
            .collect::<Vec<_>>();
        query("INSERT INTO public.documentation_passages AS passage(fingerprint,title,content)
            SELECT fingerprint,title,content FROM unnest($1::text[],$2::text[],$3::text[]) AS next(fingerprint,title,content)
            ON CONFLICT(fingerprint) DO UPDATE SET title=EXCLUDED.title, content=EXCLUDED.content,
                model_key=NULL, dimensions=NULL, embedding=NULL
            WHERE passage.title IS DISTINCT FROM EXCLUDED.title OR passage.content IS DISTINCT FROM EXCLUDED.content")
            .bind(&keys).bind(&titles).bind(&texts).execute(&mut *db).await
            .map_err(|error| Error::Database("publish current documentation passages", error))?;
    }
    let verified = if missing.is_empty() {
        previous
    } else {
        indexed(db).await?
    };
    if verified.len() != corpus.passages.len()
        || values
            .iter()
            .any(|(key, _, _, expected)| verified.get(*key) != Some(expected))
    {
        return Err(invalid(
            "The current documentation lexical index is incomplete.",
        ));
    }
    Ok(removed)
}

async fn load_for_refresh(root: PathBuf) -> Result<Corpus, Error> {
    tokio::task::spawn_blocking(move || load_corpus(&root))
        .await
        .map_err(|_| invalid("Documentation source collection did not complete."))?
}

async fn attempt(
    database: &Settings,
    root: &Path,
    corpus: &Corpus,
    checkup: &Check,
) -> Result<Ready, Error> {
    let mut session = database
        .connect_for_write("galaris-documentation-refresh")
        .await
        .map_err(Error::Transaction)?;
    let mut tx = session
        .begin()
        .await
        .map_err(|error| Error::Database("begin documentation refresh", error))?;
    let result = async {
        let removed = publish(&mut tx, corpus).await?;
        for language in LANGUAGES {
            let path = format!("docs/{language}/user/navigation.md");
            let page = corpus
                .page_at(&path)
                .ok_or_else(|| invalid(format!("Missing documentation entrypoint: {path}")))?;
            let result = search_for_readiness(
                &mut tx,
                corpus,
                &Search::navigation(&page.title, language, &path),
            )
            .await?;
            let hit = result
                .hits
                .first()
                .filter(|hit| hit.uri == page.uri())
                .ok_or_else(|| invalid(format!("Navigation guide is not searchable: {path}")))?;
            let excerpt = page.text_range(hit.offset, hit.max_chars);
            if hit.checksum != page.checksum || excerpt.trim_matches(space).is_empty() {
                return Err(invalid(format!("Navigation search/read mismatch: {path}")));
            }
        }
        // Re-open the packaged sources, not a cached file-stat signature: a
        // same-size concurrent edit cannot bless or commit a stale index.
        check(
            &load_for_refresh(root.to_owned()).await?,
            Some(&checkup.content_revision),
        )?;
        Ok(Ready {
            content_revision: checkup.content_revision.clone(),
            corpus_revision: corpus.revision.clone(),
            build_version: corpus.build_version.clone(),
            pages: checkup.pages,
            indexed_passages: checkup.passages,
            removed_passages: removed,
            checked_languages: LANGUAGES,
        })
    }
    .await;
    match result {
        Ok(ready) => {
            tx.commit()
                .await
                .map_err(|error| Error::Database("commit documentation readiness", error))?;
            Ok(ready)
        }
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(Error::Transaction(format!(
                "{cause}\n{}",
                Error::Database("roll back documentation refresh", error)
            ))),
        },
    }
}

fn retryable(error: &Error) -> bool {
    matches!(error, Error::Database(_, cause) if cause.as_database_error().and_then(|error| error.code())
        .is_some_and(|code| matches!(code.as_ref(), "55P03" | "40P01")))
}

pub async fn refresh(
    database: &Settings,
    root: &Path,
    expected: Option<&str>,
) -> Result<Ready, Error> {
    tokio::time::timeout(Duration::from_secs(120), async {
        let corpus = load_for_refresh(root.to_owned()).await?;
        let checkup = check(&corpus, expected)?;
        loop {
            match attempt(database, root, &corpus, &checkup).await {
                Err(error) if retryable(&error) => {
                    use std::io::Write as _;
                    let mut diagnostics = std::io::stderr().lock();
                    writeln!(
                        diagnostics,
                        "Documentation index is locked by another transaction; retrying..."
                    )
                    .map_err(|write| {
                        Error::Transaction(format!(
                            "{error}\nwrite documentation retry diagnostic: {}",
                            write.kind()
                        ))
                    })?;
                    drop(diagnostics);
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                result => return result,
            }
        }
    })
    .await
    .map_err(|_| Error::Timeout)?
}
