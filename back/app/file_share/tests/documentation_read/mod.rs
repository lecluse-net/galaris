use std::{fs, path::PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::*;

const PATH: &str = "docs/fr/Étoile #2.md";
const URI: &str = "galaris://documentation/docs/fr/%C3%89toile%20%232.md";

struct TestCorpus(PathBuf);

impl TestCorpus {
    fn new(content: &str) -> Self {
        let parent = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
        let root = parent.join(format!(
            "file-read-documentation-{}",
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(root.join("docs/fr")).unwrap();
        fs::write(root.join(PATH), content).unwrap();
        fs::write(root.join("other.md"), "# Outside the corpus").unwrap();
        Self(root)
    }

    fn load(&self) -> Corpus {
        documentation::load(Some(&self.0)).unwrap()
    }
}

impl Drop for TestCorpus {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn request(value: Value) -> Request {
    parse(args(value)).unwrap()
}

fn response(corpus: &Corpus, value: Value) -> Value {
    let output = Permit(()).read(corpus, request(value)).unwrap();
    serde_json::from_str(&output).unwrap()
}

#[test]
fn packaged_source_pages_use_the_python_file_read_representation() {
    let text = "# É🪐\nSpectre";
    let fixture = TestCorpus::new(text);
    let corpus = fixture.load();
    let first = response(&corpus, json!({"uri": URI, "offset": 2, "max_chars": 2}));
    assert_eq!(
        first,
        json!({
            "indexing_status": "excluded", "uri": URI, "content": "É🪐", "encoding": "utf-8",
            "media_type": "text/markdown", "start": 2, "end": 4,
            "total": text.chars().count(), "next_offset": 4, "offset_unit": "character",
            "corpus_revision": corpus.revision, "build_version": corpus.build_version,
            "checksum": hex::encode(Sha256::digest(text.as_bytes()))
        }),
    );
    let last = response(
        &corpus,
        json!({"uri": URI, "offset": first["next_offset"], "revision": null, "selector": null}),
    );
    assert_eq!(last["content"], "\nSpectre");
    assert_eq!(last["end"], first["total"]);
    assert_eq!(last["checksum"], first["checksum"]);
    assert!(last.get("next_offset").is_none());
    assert!(last.get("revision").is_none() && last.get("etag").is_none());
}

#[test]
fn public_file_read_honors_the_requested_page_and_saturates_offsets() {
    let fixture = TestCorpus::new(&"🪐".repeat(51_000));
    let corpus = fixture.load();
    let first = response(&corpus, json!({"uri": URI}));
    assert_eq!(first["end"], 20_000);
    let bounded = response(
        &corpus,
        json!({"uri": URI, "offset": -9, "max_chars": 100_000}),
    );
    assert_eq!(bounded["start"], 0);
    assert_eq!(bounded["end"], 51_000);
    assert!(bounded.get("next_offset").is_none());
    let lower = response(&corpus, json!({"uri": URI, "max_chars": -1}));
    assert_eq!(lower["content"], "🪐");
    let huge: Value = serde_json::from_str(&format!(
        r#"{{"uri":"{URI}","offset":999999999999999999999999999999999999999999999999999}}"#
    ))
    .unwrap();
    let end = response(&corpus, huge);
    assert_eq!(end["content"], "");
    assert_eq!(end["start"], 51_000);
    assert!(end.get("next_offset").is_none());
}

#[test]
fn read_accepts_only_sources_under_the_documentation_namespace() {
    let fixture = TestCorpus::new("# Open source");
    let corpus = fixture.load();
    let canonical = response(
        &corpus,
        json!({"uri": "Galaris://documentation//docs/fr/./E\u{301}toile %232.md"}),
    );
    assert_eq!(canonical["uri"], URI);
    for rejected in [
        "documentation://docs/fr/reference.md",
        "file://opaque",
        "galaris://skill/docs/fr/reference.md",
        "galaris://documentation/docs/fr/%2e%2e/reference.md",
        "galaris://documentation/docs/fr/%00reference.md",
        "galaris://documentation/docs/fr/reference.md?query",
        "galaris://documentation/docs/fr/reference.md#section",
        "galaris://documentation/docs/fr/%2reference.md",
    ] {
        assert!(
            matches!(
                parse(args(json!({"uri": rejected}))),
                Err(ReadError::InvalidArguments),
            ),
            "{rejected}"
        );
    }
    for collection in [
        "galaris://documentation",
        "galaris://documentation/docs/fr/",
    ] {
        assert!(matches!(
            parse(args(json!({"uri": collection}))),
            Err(ReadError::Collection),
        ));
    }
    for unsupported in [
        json!({"uri": URI, "revision": 1}),
        json!({"uri": URI, "selector": "/title"}),
        json!({"uri": URI, "offset": null}),
        json!({"uri": URI, "offset": 1.5}),
    ] {
        assert!(matches!(
            parse(args(unsupported)),
            Err(ReadError::InvalidArguments)
        ));
    }
    for absent in [
        "galaris://documentation/other.md",
        "galaris://documentation/docs/fr/missing.md",
    ] {
        assert_eq!(
            Permit(()).read(&corpus, request(json!({"uri": absent}))),
            Err(ReadError::NotFound),
        );
    }
}
