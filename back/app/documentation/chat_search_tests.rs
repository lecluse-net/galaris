use std::{
    future::ready,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use galaris_database::{Connection, Postgres, Settings, Transaction, query, query_scalar};
use serde_json::json;

use super::*;
use crate::{agent_search::GrantCheck, load_corpus};

const MODEL: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn invocation() -> Invocation {
    Invocation {
        agent: 17,
        requester: 18,
        room: "70000000-0000-4000-8000-000000000001".into(),
        round: "70000000-0000-4000-8000-000000000002".into(),
        slot: 1,
        request: [7; 32],
        authority: [8; 32],
    }
}

fn synthetic_corpus(revision: &str) -> Arc<Corpus> {
    Arc::new(Corpus {
        revision: revision.into(),
        build_version: "test-corpus-build".into(),
        pages: Vec::new(),
        passages: Vec::new(),
    })
}

#[test]
fn plan_cannot_choose_credentials_or_bypass_preflight() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for field in ["agent_id", "endpoint", "model_key", "query_vector", "auth"] {
        let mut bad = json!({"query":"synthetic"});
        bad[field] = json!("untrusted");
        assert!(matches!(
            plan(invocation(), &bad, synthetic_corpus("one")),
            Err(Error::InvalidArguments)
        ));
    }
    let raw = json!({"query":"synthetic"});
    let planned = plan(invocation(), &raw, synthetic_corpus("one")).unwrap();
    let result = runtime.block_on(prepare(
        planned,
        |agent| {
            assert_eq!(agent, 17);
            ready(Ok(Grant::Busy))
        },
        |_| {
            panic!("no provider request is authorized");
            #[allow(unreachable_code)]
            ready(Ok::<_, ()>(None))
        },
    ));
    assert!(matches!(result, Err(Error::Search(AgentSearchError::Busy))));
}

#[test]
fn saved_result_is_exactly_bound_to_the_call_arguments_and_corpus() {
    let options = json!({"query":"synthetic","language":"en","limit":1});
    let planned = plan(invocation(), &options, synthetic_corpus("one")).unwrap();
    let initial = seal(planned.intent().clone(), None, json!({
        "corpus_revision":"one", "build_version":"test-corpus-build", "mode":"lexical",
        "degradation_reason":"no_vector_model", "indexed_passages":0,"total_passages":0,"hits":[]
    })).unwrap();
    let decoded: Receipt = serde_json::from_slice(&serde_json::to_vec(&initial).unwrap()).unwrap();
    assert!(matches(&planned, &decoded).unwrap());
    for changed in [
        Invocation {
            slot: 2,
            ..invocation()
        },
        Invocation {
            requester: 19,
            ..invocation()
        },
        Invocation {
            agent: 19,
            ..invocation()
        },
        Invocation {
            request: [9; 32],
            ..invocation()
        },
        Invocation {
            authority: [9; 32],
            ..invocation()
        },
    ] {
        let different = plan(changed, &options, synthetic_corpus("one")).unwrap();
        assert!(!matches(&different, &decoded).unwrap());
    }
    let changed = plan(
        invocation(),
        &json!({"query":"synthetic","limit":1}),
        synthetic_corpus("one"),
    )
    .unwrap();
    assert!(!matches(&changed, &decoded).unwrap());
    let changed = plan(invocation(), &options, synthetic_corpus("two")).unwrap();
    assert!(!matches(&changed, &decoded).unwrap());

    let mut copied = serde_json::to_value(&decoded).unwrap();
    copied["result"]["degradation_reason"] = json!("rewritten");
    let corrupted: Receipt = serde_json::from_value(copied).unwrap();
    assert!(!matches(&planned, &corrupted).unwrap());
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn corpus_fixture() -> (Scratch, Arc<Corpus>) {
    let tmp = PathBuf::from(std::env::var_os("TMPDIR").expect("explicit test scratch is required"));
    assert!(
        tmp.is_absolute()
            && !tmp.starts_with(Path::new("/tmp"))
            && !tmp.starts_with(Path::new("/var/tmp"))
    );
    let scratch = Scratch(
        tmp.join(format!(
            "documentation-replay-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    std::fs::create_dir_all(scratch.0.join("docs/en")).unwrap();
    std::fs::write(
        scratch.0.join("docs/en/qualification.md"),
        "# Synthetic stewardship\n\nA lighthouse calibration receipt is retained for review.\n",
    )
    .unwrap();
    let corpus = Arc::new(load_corpus(&scratch.0).unwrap());
    (scratch, corpus)
}

struct Authority(Grant, AtomicUsize);

impl SearchAuthority for Authority {
    fn revalidate<'a>(
        &'a self,
        _: &'a mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> GrantCheck<'a> {
        assert_eq!(agent, 17);
        self.1.fetch_add(1, Ordering::SeqCst);
        Pin::from(Box::new(ready(Ok(self.0))))
    }
}

#[test]
#[ignore = "requires an isolated Atlas-converged PostgreSQL database"]
fn postgresql_reopens_the_exact_search_after_the_index_is_unavailable() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
        let settings = Settings::from_environment().unwrap();
        let mut db = settings.connect_for_write("chat_documentation_search_probe").await.unwrap();
        let database: String = query_scalar("SELECT current_database()").fetch_one(&mut db).await.unwrap();
        assert!(database == "chat_documentation_search_probe" || database.starts_with("test_concurrency_"));

        let (_scratch, corpus) = corpus_fixture();
        let args = json!({"query":"lighthouse calibration","language":"en","limit":3});
        let planned = plan(invocation(), &args, Arc::clone(&corpus)).unwrap();
        let started = planned.intent().clone();
        let calls = AtomicUsize::new(0);
        let preflight = &settings;
        let network = &settings;
        let counter = &calls;
        let prepared = prepare(
            planned,
            |agent| async move {
                assert_eq!(agent, 17);
                let mut db = preflight.connect_for_write("documentation-read-authorization").await.unwrap();
                let mut tx = db.begin().await?;
                query("SELECT pg_advisory_xact_lock(871622500)").execute(&mut *tx).await?;
                tx.commit().await?;
                Ok(Grant::Allowed)
            },
            |query_text| async move {
                assert_eq!(query_text, "lighthouse calibration");
                counter.fetch_add(1, Ordering::SeqCst);
                let mut db = network.connect_for_write("documentation-synthetic-embedding").await.unwrap();
                let mut tx = db.begin().await.unwrap();
                let available: bool = query_scalar("SELECT pg_try_advisory_xact_lock(871622500)")
                    .fetch_one(&mut *tx).await.unwrap();
                assert!(available, "the owner cannot call an embedding port while the preflight transaction is open");
                tx.rollback().await.unwrap();
                Ok::<_, ()>(Some((MODEL.into(), vec![0.2, 0.8])))
            },
        ).await.unwrap();
        let live = Authority(Grant::Allowed, AtomicUsize::new(0));
        let mut tx = db.begin().await.unwrap();
        for passage in &corpus.passages {
            query("INSERT INTO public.documentation_passages(fingerprint,title,content,model_key,dimensions,embedding)
                   VALUES($1,$2,$3,$4,2,'[0.2,0.8]'::public.vector)")
                .bind(&passage.fingerprint).bind(passage.index_title(&corpus))
                .bind(passage.text(&corpus)).bind(MODEL).execute(&mut *tx).await.unwrap();
        }
        let receipt = finish(&mut tx, &started, prepared, &live).await.unwrap();
        assert_eq!(receipt.result()["mode"], "hybrid");
        assert!(receipt.result()["hits"].as_array().unwrap().iter().any(|hit| {
            hit["uri"] == "galaris://documentation/docs/en/qualification.md"
                && hit["excerpt"].as_str().unwrap().contains("lighthouse calibration")
        }));
        assert_eq!(receipt.semantic_key.as_deref(), Some(MODEL));
        let checkpoint = serde_json::to_vec(&receipt).unwrap();
        assert!(!String::from_utf8_lossy(&checkpoint).contains("query_vector"));
        tx.rollback().await.unwrap();

        let plan = plan(invocation(), &args, Arc::clone(&corpus)).unwrap();
        let restored: Receipt = serde_json::from_slice(&checkpoint).unwrap();
        let mut tx = db.begin().await.unwrap();
        // Had reopening reranked, even lexical SELECT would fail.
        query("ALTER TABLE public.documentation_passages RENAME TO fixture_index_unavailable").execute(&mut *tx).await.unwrap();
        let result = reopen(&mut tx, &plan, &restored, &live).await.unwrap();
        assert_eq!(result, receipt.result());
        assert!(matches!(
            reopen(&mut tx, &plan, &restored, &Authority(Grant::Denied, AtomicUsize::new(0))).await,
            Err(Error::Search(AgentSearchError::Denied))
        ));
        tx.rollback().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(live.1.load(Ordering::SeqCst), 2);
    });
}
