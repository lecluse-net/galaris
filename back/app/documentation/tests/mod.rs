use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

use super::{
    catalogue::{page_info, page_list, read_page},
    corpus::{SourceError, load_root},
    readiness::{check_corpus, command},
};
#[cfg(galaris_server)]
use super::{
    catalogue::catalogue,
    readiness::refresh_and_check,
    search::{EmbeddingQuery, SearchError, SearchFilters, index_embeddings, index_status, search},
};

pub(super) struct Sources(pub(super) PathBuf);

impl Sources {
    pub(super) fn new() -> Self {
        let parent = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("target"));
        fs::create_dir_all(&parent).unwrap();
        let directory = parent.join(format!("documentation-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir(&directory).unwrap();
        Self(directory)
    }

    pub(super) fn write(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub(super) fn release(&self) {
        for language in ["fr", "en"] {
            for path in [
                "README.md",
                "features.md",
                "architecture/generated/navigation.md",
            ] {
                self.write(
                    &format!("docs/{language}/{path}"),
                    "# Rules\nSynthetic observatory.",
                );
            }
            self.write(
                &format!("docs/{language}/architecture/generated/navigation.json"),
                "{}",
            );
        }
        self.write(
            "docs/fr/user/navigation.md",
            "# Navigation\n\n## Stations éclairées\nSuivre Voyage → Observatoire → Stations.\n",
        );
        self.write(
            "docs/en/user/navigation.md",
            "# Navigation\n\n## Stations\nGo to Voyage → Observatory → Stations.\n",
        );
    }
}

impl Drop for Sources {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn large_documentation_remains_readable_past_file_and_page_limits() {
    let sources = Sources::new();
    let content = format!("# Large guide\n{}\nFinish", "a".repeat(4 * 1024 * 1024));
    let path = "docs/en/large.md";
    sources.write(path, &content);
    let corpus = load_root(&sources.0, "synthetic-version".to_owned()).unwrap();
    let read = read_page(&corpus, path, 0, content.len()).unwrap();
    assert_eq!(read.content, content);
    assert_eq!(read.next_offset, None);
}

#[test]
fn manifest_confines_sources_and_preserves_character_offsets_and_heading_identity() {
    let sources = Sources::new();
    let content = "# Équipe\r\n\r\n## **Petite** station `x`\r\n🪐 Une station.\r\n\r\n```sh\r\n# Ignorer ce commentaire\r\n```\r\n\r\nOrbite\r\n------\r\nDernières notes.\r\n";
    sources.write("docs/fr/Étoile #2.md", content);
    sources.write(
        "_bmad-output/backlog/story-future.md",
        "---\ntype: story\nstatus: draft\ndocumentation: true\n---\n# Future\nTo be developed.",
    );
    sources.write(
        "_bmad-output/initiative-galaris/initiative-galaris.md",
        "---\ntype: initiative\nstatus: in-progress\ndocumentation: true\n---\n# Initiative",
    );
    sources.write("synthetic-secret.md", "Synthetic out-of-corpus value");
    symlink(
        sources.0.join("synthetic-secret.md"),
        sources.0.join("docs/fr/escape.md"),
    )
    .unwrap();
    symlink(&sources.0, sources.0.join("docs/escape-directory")).unwrap();
    sources.write("docs/fr/hidden.txt", "Not shipped");
    let corpus = load_root(&sources.0, "synthetic-version".to_owned()).unwrap();
    assert_eq!(corpus.pages.len(), 3);
    assert!(matches!(
        corpus.page_at("../../synthetic-secret.md"),
        Err(SourceError::Missing)
    ));
    assert!(matches!(
        corpus.page_at("docs/fr/escape.md"),
        Err(SourceError::Missing)
    ));
    let plan = corpus.page_at("project/plans/future.md").unwrap();
    assert_eq!((plan.kind, plan.status.as_str()), ("plan", "draft"));
    let passage = corpus
        .passages
        .iter()
        .find(|passage| corpus.pages[passage.page].path == plan.path)
        .unwrap();
    assert_eq!(passage.text(plan), "# Future\nTo be developed.");
    assert_eq!(
        plan.read(passage.start, passage.end - passage.start),
        passage.text(plan)
    );
    let page = corpus.page_at("docs/fr/Étoile #2.md").unwrap();
    assert_eq!(
        page.uri(),
        "galaris://documentation/docs/fr/%C3%89toile%20%232.md"
    );
    assert_eq!(page.content(), content.replace("\r\n", "\n"));
    assert_eq!(page.media_type(), "text/markdown");
    let passages = corpus
        .passages
        .iter()
        .filter(|passage| corpus.pages[passage.page].path == page.path)
        .collect::<Vec<_>>();
    assert_eq!(passages.len(), 3);
    assert_eq!(passages[1].heading, "Équipe > **Petite** station `x`");
    assert_eq!(passages[2].heading, "Équipe > Orbite");
    // Frozen from the Python corpus loader: an existing PostgreSQL vector must
    // still identify the same source passage when the backend changes.
    assert_eq!(
        passages
            .iter()
            .map(|passage| passage.fingerprint.as_str())
            .collect::<Vec<_>>(),
        [
            "7430861e33091fb9a547fa84c0c2e53d6fadf7cb18ebea149d72cf8a1fbfd2ea",
            "6ebd76c0e9cfa74bc7a0556e9e54d8f3c968d93a09cbb548946f4a83f7d82dbc",
            "d443843ced911b052c8ae1638ca01b2856d2d8dfaca2c29c506586977bec3139",
        ]
    );
    for passage in passages {
        assert_eq!(
            page.read(passage.start, passage.end - passage.start),
            passage.text(page)
        );
    }
    assert_eq!(page.read(2, 1), "É");
}

#[test]
fn bmad_publication_preserves_uris_and_revokes_access_on_reload() {
    let sources = Sources::new();
    let epic = "_bmad-output/initiative-galaris/tickets/epic-orbit/epic-orbit.md";
    let published = "---\ntype: epic\nstatus: in-progress\ndocumentation: true\n---\n# Orbit";
    sources.write(epic, published);
    sources.write("_bmad-output/decisions/orbit.md", "# Decision");
    sources.write("_bmad-output/audits/orbit.md", published);
    sources.write("_bmad-output/backlog/story-internal-plan.md", "# Private");
    sources.write("_bmad-output/initiative-galaris/notes.md", published);
    let mut saved = None;
    let corpus = super::corpus::reload(Some(&sources.0), &mut saved).unwrap();
    assert_eq!(corpus.pages.len(), 2);
    let plan = corpus.page_at("project/plans/orbit.md").unwrap();
    assert_eq!(plan.uri(), "galaris://documentation/project/plans/orbit.md");
    assert_eq!(plan.status, "in-progress");
    let decision = corpus.page_at("project/decisions/orbit.md").unwrap();
    assert_eq!(decision.kind, "decision");

    sources.write("_bmad-output/backlog/spike-orbit.md", published);
    assert!(matches!(
        super::corpus::reload(Some(&sources.0), &mut saved),
        Err(SourceError::Invalid(_))
    ));
    let private = "---\nstatus: draft\n---\n# Notes\ndocumentation: true\n";
    sources.write(epic, private);
    sources.write("_bmad-output/backlog/spike-orbit.md", private);
    let updated = super::corpus::reload(Some(&sources.0), &mut saved).unwrap();
    assert_eq!(updated.pages.len(), 1);
    assert!(updated.page_at("project/plans/orbit.md").is_err());
}

#[tokio::test]
async fn offline_cli_checks_bilingual_presence_and_pinned_fingerprint_without_a_database() {
    let sources = Sources::new();
    sources.release();
    let root = sources.0.to_string_lossy().into_owned();
    let revision = command(
        &["revision".to_owned(), "--root".to_owned(), root.clone()],
        None,
    )
    .await
    .unwrap();
    let report = command(
        &[
            "check".to_owned(),
            "--root".to_owned(),
            root.clone(),
            "--expected-revision".to_owned(),
            revision.clone(),
        ],
        None,
    )
    .await
    .unwrap();
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["content_revision"], revision);
    assert_eq!(report["pages"], 10);
    assert!(
        command(
            &["refresh".to_owned(), "--root".to_owned(), root.clone()],
            None
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("not allowed")
    );

    let original = load_root(&sources.0, "different-label".to_owned()).unwrap();
    assert_eq!(check_corpus(&original, None).unwrap(), revision);
    sources.write(
        "docs/fr/user/navigation.md",
        "# Nouvelle navigation\nNouveau trajet.",
    );
    let modified = load_root(&sources.0, "different-label".to_owned()).unwrap();
    assert!(
        check_corpus(&modified, Some(&revision))
            .unwrap_err()
            .to_string()
            .contains("differs")
    );
    sources.write("docs/en/user/local-only.md", "# Extra");
    let unmatched = load_root(&sources.0, "different-label".to_owned()).unwrap();
    assert!(
        check_corpus(&unmatched, None)
            .unwrap_err()
            .to_string()
            .contains("counterparts")
    );
    fs::remove_file(sources.0.join("docs/en/user/navigation.md")).unwrap();
    let incomplete = load_root(&sources.0, "different-label".to_owned()).unwrap();
    assert!(
        check_corpus(&incomplete, None)
            .unwrap_err()
            .to_string()
            .contains("Missing documentation entrypoint")
    );
}

#[test]
fn listing_cursor_tracks_the_manifest_and_reads_next_character_offsets() {
    let sources = Sources::new();
    sources.release();
    let path = "docs/fr/user/navigation.md";
    let before = load_root(&sources.0, "synthetic-version".into()).unwrap();
    let first = page_list(&before, "docs/fr", 2, None).unwrap();
    assert_eq!(first.entries.len(), 2);
    assert!(first.truncated);
    let second = page_list(&before, "docs/fr", 5, first.next_cursor.as_deref()).unwrap();
    assert_eq!(second.entries.len(), 3);
    assert!(!second.truncated);
    assert!(page_list(&before, "docs/fr/user/navigation.md", 3, None).is_err());

    let info = page_info(&before, path).unwrap();
    let initial = read_page(&before, path, 0, 27).unwrap();
    let last = read_page(&before, path, initial.next_offset.unwrap(), 100_000).unwrap();
    assert_eq!(initial.corpus_revision, info.metadata.corpus_revision);
    assert_eq!(initial.checksum, info.checksum);
    assert_eq!(initial.end, last.start);
    assert_eq!(last.end, last.total);
    assert_eq!(last.next_offset, None);
    let reopened = format!("{}{}", initial.content, last.content);
    assert_eq!(reopened, before.page_at(path).unwrap().content());
    assert_eq!(reopened.len(), info.size);
    assert_eq!(last.offset_unit, "character");

    sources.write(path, "# Nav\nNew heading");
    let after = load_root(&sources.0, "synthetic-version".into()).unwrap();
    assert!(
        page_list(&after, "docs/fr", 2, first.next_cursor.as_deref())
            .err()
            .unwrap()
            .to_string()
            .contains("changed")
    );
}

#[tokio::test]
async fn mounted_snapshots_refresh_without_restarting_and_packaged_views_stay_immutable() {
    use std::sync::Arc;

    use super::Snapshots;

    let sources = Sources::new();
    let current = "docs/fr/user/navigation.md";
    sources.write(current, "# Navigation\n\nLe tunnel rouge.");
    sources.write(
        "docs/fr/user/observatory.md",
        "# Observatoire\n\nPage indépendante.",
    );
    let development = Snapshots::fixture(sources.0.clone(), true);
    let packaged = Snapshots::fixture(sources.0.clone(), false);

    let first = development.current().await.unwrap();
    assert!(Arc::ptr_eq(&first, &development.current().await.unwrap()));
    let frozen = packaged.current().await.unwrap();
    let first_page = page_list(&first, "docs/fr/user", 1, None).unwrap();
    let cursor = first_page.next_cursor.as_deref().unwrap();
    // Rewrite in place with a same-size edit. An old operation may still use
    // its coherent manifest, but the next operation must see the revision.
    sources.write(current, "# Navigation\n\nLe tunnel mauve.");
    let after = development.current().await.unwrap();
    assert_ne!(first.revision, after.revision);
    assert!(first.page_at(current).unwrap().content().contains("rouge"));
    assert!(after.page_at(current).unwrap().content().contains("mauve"));
    let unchanged = "docs/fr/user/observatory.md";
    assert!(std::ptr::eq(
        first.page_at(unchanged).unwrap().content(),
        after.page_at(unchanged).unwrap().content(),
    ), "Unchanged documentation bytes should be shared between live snapshots");
    assert!(page_list(&first, "docs/fr/user", 1, Some(cursor)).is_ok());
    assert!(page_list(&after, "docs/fr/user", 1, Some(cursor)).is_err());
    assert!(Arc::ptr_eq(&frozen, &packaged.current().await.unwrap()));

    // A symlink swapped into an allowlisted path cannot appear in the next
    // manifest; only the earlier pinned view retains the old valid source.
    let source = sources.0.join(current);
    fs::remove_file(&source).unwrap();
    sources.write("out-of-corpus.md", "# Synthetic outside source");
    symlink(sources.0.join("out-of-corpus.md"), &source).unwrap();
    let latest = development.clone().current().await.unwrap();
    assert!(matches!(latest.page_at(current), Err(SourceError::Missing)));
    assert!(after.page_at(current).unwrap().content().contains("mauve"));
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_documentation_search_rebuild_and_reopen_translated_source()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use crate::core::{database, settings::Settings};

    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let sources = Sources::new();
    sources.release();
    sources.write(
        "_bmad-output/backlog/story-future.md",
        "---\ntype: story\nstatus: draft\ndocumentation: true\n---\n# Station future\nAjouter des stations éclairées automatiques.",
    );
    let corpus = load_root(&sources.0, "synthetic-version".into())?;
    assert!(
        refresh_and_check(&corpus, Some("outdated"), &mut db)
            .await
            .is_err()
    );
    let first = refresh_and_check(&corpus, None, &mut db).await?;
    assert_eq!(first.indexed_passages, corpus.passage_count());
    let view = catalogue(&corpus, None, &mut db).await?;
    assert_eq!(view.entrypoints.len(), 8);
    assert_eq!(view.languages.get("fr"), Some(&5));
    assert_eq!(view.source_kinds.get("plan"), Some(&1));
    assert_eq!(view.index.indexed_passages as usize, view.passages);
    // An upgrade can leave an entire previous edition alongside the live index.
    sqlx::query("SET LOCAL plan_cache_mode = force_generic_plan")
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT INTO public.documentation_passages(fingerprint,title,content)
         SELECT 'retired-' || i, 'Synthetic edition', 'Outdated' FROM generate_series(1,1024) i",
    )
    .execute(&mut *db)
    .await?;
    assert_eq!(
        refresh_and_check(&corpus, None, &mut db).await?.removed_passages,
        1024
    );
    sqlx::query("SET LOCAL plan_cache_mode = DEFAULT")
        .execute(&mut *db)
        .await?;
    assert_eq!(
        refresh_and_check(&corpus, None, &mut db)
            .await?
            .removed_passages,
        0
    );
    let filters = SearchFilters {
        language: "fr",
        domain: "user",
        ..SearchFilters::default()
    };
    let result = search(
        &corpus,
        "Où trouver les stations de l’observatoire ?",
        filters,
        EmbeddingQuery::Disabled,
        &mut db,
    )
    .await?;
    assert_eq!(result.mode, "lexical");
    assert_eq!(result.degradation_reason, Some("no_vector_model"));
    assert_eq!(
        result.hits[0].uri,
        "galaris://documentation/docs/fr/user/navigation.md"
    );
    let hit = &result.hits[0];
    let path = "docs/fr/user/navigation.md";
    let reopened = corpus.page_at(path)?;
    assert_eq!(reopened.checksum, hit.checksum);
    assert!(
        reopened
            .read(hit.offset, hit.max_chars)
            .contains("Voyage → Observatoire → Stations")
    );

    let key = "a".repeat(64);
    let count = index_embeddings(&corpus, &key, 201, &mut db, |texts| async move {
        Ok(texts
            .iter()
            .map(|text| {
                if text.contains("éclairées") {
                    vec![1.0, 0.0]
                } else {
                    vec![0.0, 1.0]
                }
            })
            .collect())
    })
    .await?;
    assert_eq!(count as usize, corpus.passage_count());
    assert_eq!(
        index_embeddings(&corpus, &key, 200, &mut db, |_| async {
            Err(SearchError::Provider)
        })
        .await?,
        0,
        "Already indexed rows must not contact the provider"
    );
    let vector = EmbeddingQuery::Vector {
        model_key: &key,
        value: &[1.0, 0.0],
    };
    let hybrid = search(&corpus, "astronomie", filters, vector, &mut db).await?;
    assert_eq!(hybrid.mode, "hybrid");
    assert_eq!(hybrid.degradation_reason, None);
    assert_eq!(hybrid.hits[0].uri, reopened.uri());
    let incompatible = search(
        &corpus,
        "astronomie",
        filters,
        EmbeddingQuery::Vector {
            model_key: "unknown",
            value: &[1.0, 0.0],
        },
        &mut db,
    )
    .await?;
    assert_eq!(incompatible.mode, "lexical");
    assert_eq!(
        incompatible.degradation_reason,
        Some("semantic_index_incomplete")
    );

    sources.write(
        path,
        "# Navigation\n\n## Nouveau trajet\nPrendre le tunnel du phare.\n",
    );
    let updated = load_root(&sources.0, "synthetic-new-version".into())?;
    let changed = refresh_and_check(&updated, None, &mut db).await?;
    assert_ne!(first.content_revision, changed.content_revision);
    assert!(changed.removed_passages > 0);
    let unchanged_vectors = index_status(&updated, Some(&key), &mut db)
        .await?
        .embedded_passages;
    assert_eq!(unchanged_vectors as u64, count - changed.removed_passages);
    let current = search(
        &updated,
        "tunnel du phare",
        filters,
        EmbeddingQuery::ProviderUnavailable,
        &mut db,
    )
    .await?;
    assert_eq!(
        current.degradation_reason,
        Some("semantic_provider_unavailable")
    );
    let hit = &current.hits[0];
    let current_page = updated.page_at(path)?;
    assert_ne!(hit.checksum, reopened.checksum);
    assert!(
        current_page
            .read(hit.offset, hit.max_chars)
            .contains("tunnel du phare")
    );

    // A caller which retained the earlier manifest must not repopulate the index
    // or mutate the active revision merely by searching it.
    let count = index_status(&updated, None, &mut db)
        .await?
        .indexed_passages;
    let _stale = search(
        &corpus,
        "observatoire",
        filters,
        EmbeddingQuery::Disabled,
        &mut db,
    )
    .await?;
    assert_eq!(
        index_status(&updated, None, &mut db)
            .await?
            .indexed_passages,
        count
    );
    db.rollback().await?;
    Ok(())
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_documentation_search_deduplicates_translations_without_hiding_native_plans()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use crate::core::{database, settings::Settings};

    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let sources = Sources::new();
    sources.write(
        "docs/fr/project/plans/orbital.md",
        "# Observatoire Kepler\n\nProcédure actuelle de l’observatoire.",
    );
    sources.write(
        "docs/en/project/plans/orbital.md",
        "# Observatoire Kepler\n\nCurrent observatory procedure.",
    );
    sources.write(
        "_bmad-output/backlog/spike-orbital.md",
        "---\ntype: spike\nstatus: draft\ndocumentation: true\n---\n# Observatoire Kepler\n\nUne nouvelle station proposée.",
    );
    let corpus = load_root(&sources.0, "synthetic-version".into())?;
    super::search::synchronize(&corpus, &mut db).await?;
    let result = search(
        &corpus,
        "Observatoire Kepler",
        SearchFilters::default(),
        EmbeddingQuery::Disabled,
        &mut db,
    )
    .await?;
    let uris = result
        .hits
        .iter()
        .map(|hit| hit.uri.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        uris.len(),
        2,
        "One translated guide and one independent plan: {uris:?}"
    );
    assert!(matches!(
        uris[0],
        "galaris://documentation/docs/fr/project/plans/orbital.md"
            | "galaris://documentation/docs/en/project/plans/orbital.md"
    ));
    assert_eq!(uris[1], "galaris://documentation/project/plans/orbital.md");
    db.rollback().await?;
    Ok(())
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_documentation_refresh_does_not_wait_for_in_flight_embeddings_or_restore_retired_rows()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use std::{sync::Arc, time::Duration};

    use tokio::{sync::oneshot, time::timeout};

    use crate::core::{database, settings::Settings};

    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let sources = Sources::new();
    sources.release();
    let original = Arc::new(load_root(&sources.0, "synthetic-version".into())?);
    let mut initial = pool.begin().await?;
    refresh_and_check(&original, None, &mut initial).await?;
    initial.commit().await?;
    let (begin, begun) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let task_pool = pool.clone();
    let task_corpus = Arc::clone(&original);
    let indexing = tokio::spawn(async move {
        let mut batch = task_pool.begin().await?;
        let updated = index_embeddings(
            &task_corpus,
            "synthetic-racing-model",
            200,
            &mut batch,
            |texts| async move {
                let _ = begin.send(());
                released.await.map_err(|_| SearchError::Provider)?;
                Ok(vec![vec![1.0, 0.0]; texts.len()])
            },
        )
        .await?;
        batch.commit().await?;
        Ok::<u64, SearchError>(updated)
    });
    timeout(Duration::from_secs(5), begun).await??;
    sources.write(
        "docs/fr/user/navigation.md",
        "# Navigation\nRester sur le nouveau chemin.",
    );
    let active = load_root(&sources.0, "synthetic-new-version".into())?;
    let mut refresh = pool.begin().await?;
    let report = timeout(
        Duration::from_secs(5),
        refresh_and_check(&active, None, &mut refresh),
    )
    .await??;
    assert!(report.removed_passages > 0);
    let survivor = active.passages.iter().find(|passage|
        original.passages.iter().any(|old| old.fingerprint == passage.fingerprint)
    ).expect("there must be an unchanged guide");
    sqlx::query(
        "UPDATE public.documentation_passages SET model_key='synthetic-newer-model',
             dimensions=2,embedding='[0,1]'::public.vector WHERE fingerprint=$1",
    )
    .bind(&survivor.fingerprint)
    .execute(&mut *refresh)
    .await?;
    refresh.commit().await?;
    release
        .send(())
        .map_err(|_| "Embedding task stopped early")?;
    let updated = timeout(Duration::from_secs(5), indexing).await???;
    assert_eq!(
        updated as usize,
        original.passage_count() - report.removed_passages as usize - 1
    );
    let mut verification = pool.acquire().await?;
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT fingerprint FROM public.documentation_passages ORDER BY fingerprint",
    )
    .fetch_all(&mut *verification)
    .await?;
    let mut current = active
        .passages
        .iter()
        .map(|passage| passage.fingerprint.clone())
        .collect::<Vec<_>>();
    current.sort_unstable();
    assert_eq!(
        keys, current,
        "The late embedding may only update surviving rows"
    );
    let status = index_status(&active, Some("synthetic-racing-model"), &mut verification).await?;
    assert_eq!(status.embedded_passages as u64, updated);
    let newer = index_status(&active, Some("synthetic-newer-model"), &mut verification).await?;
    assert_eq!(newer.embedded_passages, 1, "Late results must preserve a replacement vector");
    Ok(())
}
