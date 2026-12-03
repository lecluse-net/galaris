use std::fs;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::{Error, IMAGES, QUALIFICATION, SOURCE, UPGRADE, arguments, run, validate_promotion};
use sha2::{Digest, Sha256};

const PREVIOUS: &str = "sha256:previous";
const CANDIDATE: &str = "sha256:candidate";
const FRONTEND: &str = "sha256:frontend";
const BACK_TAG: &str = "galaris-release-back:synthetic";
const FRONT_TAG: &str = "galaris-release-front:synthetic";

struct Bundle {
    directory: TempDir,
    upgrade: Value,
    qualification: Value,
}

impl Bundle {
    fn new() -> Self {
        let scratch = std::path::PathBuf::from(std::env::var_os("HOME").expect("container HOME"))
            .join(".codex/tmp/assistant");
        fs::create_dir_all(&scratch).unwrap();
        let mut bundle = Self {
            directory: tempfile::Builder::new()
                .prefix("release-evidence-")
                .tempdir_in(scratch)
                .unwrap(),
            upgrade: json!({"candidate_image":CANDIDATE, "previous_image":PREVIOUS,
                "convergence":"passed", "restoration":"passed",
                "tests_commit":"synthetic-source", "tests_sha256":"synthetic-test-proof",
                "dataset":"synthetic; no production volume"}),
            qualification: json!({"images":{(BACK_TAG):CANDIDATE,(FRONT_TAG):FRONTEND},
                "unconsumed_metadata":"synthetic"}),
        };
        bundle.write(SOURCE, format!("{}\n", "a".repeat(40)));
        bundle.write(
            IMAGES,
            format!("{CANDIDATE} {BACK_TAG}\n{FRONTEND} {FRONT_TAG}\n"),
        );
        bundle.reseal();
        bundle
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.directory.path().join(name), bytes).unwrap();
    }

    fn reseal(&mut self) {
        let raw = serde_json::to_vec_pretty(&self.upgrade).unwrap();
        self.qualification["upgrade_sha256"] = json!(format!("{:x}", Sha256::digest(&raw)));
        self.write(UPGRADE, raw);
        self.write(
            QUALIFICATION,
            serde_json::to_vec(&self.qualification).unwrap(),
        );
    }

    fn check(&self, installed: &str) -> Result<(), Error> {
        validate_promotion(self.directory.path(), installed)
    }

    fn snapshot(&self) -> BTreeBytes {
        fs::read_dir(self.directory.path())
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), fs::read(entry.path()).unwrap())
            })
            .collect()
    }
}

type BTreeBytes = std::collections::BTreeMap<std::ffi::OsString, Vec<u8>>;

#[test]
fn first_install_qualified_upgrade_and_idempotent_redeployment_are_read_only() {
    let bundle = Bundle::new();
    let before = bundle.snapshot();
    for installed in ["", PREVIOUS, CANDIDATE] {
        assert!(bundle.check(installed).is_ok());
    }
    assert!(matches!(
        bundle.check("sha256:foreign-installed"),
        Err(Error::InstalledImageMismatch)
    ));
    assert_eq!(bundle.snapshot(), before);
}

#[test]
fn commits_and_unique_candidate_backend_cannot_diverge() {
    let bundle = Bundle::new();
    for invalid in [
        "working-tree qualification",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaax",
    ] {
        bundle.write(SOURCE, invalid);
        assert!(matches!(
            bundle.check(PREVIOUS),
            Err(Error::UncommittedSource)
        ));
    }
    bundle.write(SOURCE, "b".repeat(40));
    for row in [
        String::new(),
        format!("sha256:changed {BACK_TAG}\n"),
        format!("{CANDIDATE} {BACK_TAG}\nsha256:other galaris-release-back:second\n"),
    ] {
        bundle.write(IMAGES, row);
        assert!(matches!(
            bundle.check(PREVIOUS),
            Err(Error::CandidateMismatch)
        ));
    }
}

#[test]
fn both_rehearsal_outcomes_and_their_provenance_are_required_even_if_resealed() {
    for (field, bad) in [
        ("previous_image", json!("galaris-release-back:mutable")),
        ("convergence", json!("failed")),
        ("restoration", Value::Null),
        ("tests_commit", json!("")),
        ("tests_sha256", Value::Null),
    ] {
        let mut bundle = Bundle::new();
        bundle.upgrade[field] = bad;
        bundle.reseal();
        assert!(match field {
            "previous_image" => matches!(bundle.check(""), Err(Error::PreviousImageMissing)),
            "convergence" | "restoration" =>
                matches!(bundle.check(""), Err(Error::UpgradeNotPassed)),
            _ => matches!(bundle.check(""), Err(Error::MissingTestProvenance)),
        });
    }
}

#[test]
fn all_image_identities_and_the_exact_upgrade_bytes_are_bound() {
    let bundle = Bundle::new();
    bundle.write(
        IMAGES,
        format!("{CANDIDATE} {BACK_TAG}\nsha256:other-frontend {FRONT_TAG}\n"),
    );
    assert!(matches!(
        bundle.check(CANDIDATE),
        Err(Error::QualifiedImagesMismatch)
    ));
    bundle.write(
        IMAGES,
        format!("{CANDIDATE} {BACK_TAG}\n{FRONTEND} {FRONT_TAG}\n"),
    );
    let mut raw = fs::read(bundle.directory.path().join(UPGRADE)).unwrap();
    raw.push(b'\n'); // Same JSON values, different evidence bytes.
    bundle.write(UPGRADE, raw);
    let before = bundle.snapshot();
    assert!(matches!(
        bundle.check(CANDIDATE),
        Err(Error::UpgradeDigestMismatch)
    ));
    assert_eq!(bundle.snapshot(), before);
}

#[test]
fn malformed_or_unreadable_evidence_fails_without_exposing_file_contents() {
    let bundle = Bundle::new();
    bundle.write(
        IMAGES,
        "synthetic-private-digest missing-tag unexpected-third-field",
    );
    let error = bundle.check(PREVIOUS).unwrap_err();
    assert!(matches!(error, Error::Invalid(IMAGES)));
    assert!(!error.to_string().contains("synthetic-private-digest"));
    bundle.write(
        IMAGES,
        format!("{CANDIDATE} {BACK_TAG}\n{FRONTEND} {FRONT_TAG}\n"),
    );
    bundle.write(
        UPGRADE,
        "{\"tests_commit\": [\"synthetic-private-test-detail\"]}",
    );
    let error = bundle.check(PREVIOUS).unwrap_err();
    assert!(matches!(error, Error::Invalid(UPGRADE)));
    assert!(!error.to_string().contains("synthetic-private-test-detail"));
    fs::remove_file(bundle.directory.path().join(UPGRADE)).unwrap();
    assert!(matches!(
        bundle.check(PREVIOUS),
        Err(Error::Read(UPGRADE, std::io::ErrorKind::NotFound))
    ));
}

#[test]
fn cli_uses_the_installed_observation_and_never_ignores_an_unknown_argument() {
    let bundle = Bundle::new();
    let invoke = |installed: &str| {
        vec![
            "promote".into(),
            bundle.directory.path().into(),
            "--installed".into(),
            installed.into(),
        ]
    };
    assert_eq!(run(invoke(PREVIOUS)), 0);
    assert_eq!(run(invoke("sha256:foreign")), 1);
    let mut invalid = invoke(PREVIOUS);
    invalid.push("--allow-unknown".into());
    assert_eq!(run(invalid), 2);
    let (path, default) =
        arguments(vec!["promote".into(), bundle.directory.path().into()]).unwrap();
    assert_eq!(path, bundle.directory.path());
    assert!(default.is_empty());
}
