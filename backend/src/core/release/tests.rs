use super::*;
use uuid::Uuid;

struct Bundle(std::path::PathBuf);
impl Drop for Bundle {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}
impl Bundle {
    fn command(&self, mode: &str, options: &[&str]) -> Result<()> {
        let mut args = vec![mode.to_owned(), self.0.to_str().unwrap().to_owned()];
        args.extend(options.iter().map(|s| s.to_string()));
        run(&args)
    }
    fn new() -> Self {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        for (name, data) in [
            ("SOURCE_COMMIT", "a".repeat(40)),
            ("REFERENCE_IMAGE_ID", digest('c')),
            (
                "IMAGE_IDS",
                format!(
                    "{} galaris-release-rust-back:test\n{} galaris-release-front:test\n",
                    digest('a'),
                    digest('b')
                ),
            ),
            ("images.tar.gz", "synthetic".into()),
            ("compose.release.yaml", "services: {}".into()),
        ] {
            fs::write(dir.join(name), data).unwrap();
        }
        let bundle = Self(dir);
        bundle.record();
        bundle
    }
    fn record(&self) {
        self.command(
            "record-upgrade",
            &[
                "--previous",
                &digest('d'),
                "--previous-rust",
                &digest('e'),
                "--candidate",
                &digest('c'),
                "--candidate-rust",
                &digest('a'),
                "--tests-commit",
                "source",
                "--tests-sha256",
                "fixture",
            ],
        )
        .unwrap();
    }
    fn qualify(&self) {
        self.command(
            "qualify",
            &[
                "--standalone-tested",
                "--tests-commit",
                "source",
                "--tests-sha256",
                "fixture",
            ],
        )
        .unwrap();
    }
}
#[test]
fn promotion_binds_installed_pair_and_exact_tested_upgrade() {
    let bundle = Bundle::new();
    let promote =
        |p: &str, r: &str| bundle.command("promote", &["--installed", p, "--installed-rust", r]);
    bundle.command("check-upgrade", &[]).unwrap();
    assert!(bundle.command("qualify", &[]).is_err());
    assert!(promote("", "").is_err());
    bundle.qualify();
    promote(&digest('d'), &digest('e')).unwrap();
    promote("", &digest('e')).unwrap();
    promote("", &digest('a')).unwrap();
    assert!(promote(&digest('c'), &digest('a')).is_err());
    assert!(promote(&digest('d'), &digest('a')).is_err());
    assert!(promote("", &digest('f')).is_err());
    let path = bundle.0.join(UPGRADE);
    let mut bytes = fs::read(&path).unwrap();
    bytes.push(b' ');
    fs::write(&path, bytes).unwrap();
    assert!(promote("", &digest('a')).is_err());
    fs::write(bundle.0.join("TESTED_IMAGE_IDS"), "old").unwrap();
    bundle.record();
    assert!(!bundle.0.join("TESTED_IMAGE_IDS").exists());
    assert!(!bundle.0.join(QUALIFICATION).exists());
    bundle.qualify();
    fs::write(bundle.0.join("SOURCE_COMMIT"), "uncommitted").unwrap();
    assert!(promote("", "").is_err());
}
#[test]
fn qualification_rejects_replaced_images_and_failed_rehearsals() {
    let b = Bundle::new();
    let check = || b.command("check-upgrade", &[]);
    let path = b.0.join(UPGRADE);
    let proof: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for key in [
        "candidate_image",
        "candidate_rust_image",
        "previous_image",
        "tests_commit",
        "tests_sha256",
        "restoration",
        "convergence",
    ] {
        let mut invalid = proof.clone();
        invalid[key] = json!("");
        publish_json(&b.0, UPGRADE, &invalid).unwrap();
        assert!(check().is_err(), "{key}");
    }
    publish_json(&b.0, UPGRADE, &proof).unwrap();
    check().unwrap();
    fs::write(b.0.join("REFERENCE_IMAGE_ID"), digest('f')).unwrap();
    assert!(check().is_err());
    fs::write(b.0.join("REFERENCE_IMAGE_ID"), digest('c')).unwrap();
    let file = b.0.join("IMAGE_IDS");
    let original = fs::read_to_string(&file).unwrap();
    for tag in ["rust-back:test", "rust-back:other", "back:test"] {
        fs::write(
            &file,
            format!("{original}{} galaris-release-{tag}\n", digest('f')),
        )
        .unwrap();
        assert!(check().is_err());
    }
}
#[test]
fn release_requires_pinned_services_and_consistent_settings_without_disclosure() {
    let b = Bundle::new();
    let ids = images(&b.0).unwrap();
    let env = json!({"POSTGRES_HOST":"test","POSTGRES_PORT":"5432","POSTGRES_DB":"db","POSTGRES_USER":"user","POSTGRES_PASSWORD":"","ENCRYPTION_MASTER_KEY":"x".repeat(32),"APP_ENV":"","APP_HOST":"","WEBRTC_TURN_MODE":"external","WEBRTC_ICE_URLS":"","WEBRTC_TURN_HOST":"","WEBRTC_TURN_PORT":"3478","WEBRTC_TURN_RELAY_IP_RESOLVED":"","WEBRTC_TURN_SHARED_SECRET":"","WEBRTC_TURN_TTL_SECONDS":"3600"});
    let model = json!({"services":{
        "backend":{"environment":env},
        "rust-backend":{"image":digest('a'),"command":[],"pull_policy":"never","environment":env},
        "frontend":{"image":digest('b'),"pull_policy":"never"}
    }});
    compose::validate(&ids, &model).unwrap();
    for key in env.as_object().unwrap().keys() {
        let mut other = model.clone();
        other["services"]["rust-backend"]["environment"][key] = json!("undisclosed");
        let message = compose::validate(&ids, &other).unwrap_err().to_string();
        assert!(message.contains(key) && !message.contains("undisclosed"));
    }
    for (service, key, value) in [
        ("frontend", "image", json!(digest('a'))),
        ("frontend", "pull_policy", json!("always")),
        ("rust-backend", "build", json!({})),
        ("rust-backend", "command", json!(["serve-pilot"])),
        ("frontend", "depends_on", json!({"backend":{}})),
        ("rust-backend", "depends_on", json!(["backend"])),
        ("code-secrets", "image", json!(digest('a'))),
    ] {
        let mut other = model.clone();
        other["services"][service][key] = value;
        assert!(compose::validate(&ids, &other).is_err());
    }
}
