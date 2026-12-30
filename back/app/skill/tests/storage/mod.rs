use super::*;
use std::os::unix::fs::symlink;
use uuid::Uuid;

pub(in crate::app::skill) struct Fixture {
    path: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let parent = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("target/skill-test-fixtures"));
        let path = parent.join(format!("skill-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub fn library(&self) -> Library {
        Library {
            installed: self.path.clone(),
            bundled: self.path.join("bundled"),
        }
    }

    pub fn package(&self, code: &str, owner: Option<i32>) -> PathBuf {
        let base = owner.map_or_else(
            || self.path.clone(),
            |id| self.path.join(".personal").join(id.to_string()),
        );
        let dir = base.join(code);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn package_identity_bounds_reads_and_cannot_follow_links() {
    let fixture = Fixture::new();
    let home = fixture.package("project-notes", Some(7));
    fs::write(home.join("notes.txt"), "hello\r\nworld").unwrap();
    fs::write(home.join("opaque"), [0xff, 0, 0xaa]).unwrap();
    fs::write(fixture.path.join("outside"), "not a package file").unwrap();
    let package = fixture.library().package("project-notes", Some(7)).unwrap();
    let content = package.read_text("notes.txt").unwrap();
    assert_eq!(content.content, "hello\nworld");
    assert_eq!(content.size, 12);
    assert!(matches!(
        package.read_text("opaque"),
        Err(Error::Invalid(_))
    ));
    assert!(fixture.library().package("project-notes", Some(8)).is_err());
    assert!(fixture.library().package("project-notes", None).is_err());
    symlink(fixture.path.join("outside"), home.join("link")).unwrap();
    assert!(matches!(package.read_text("link"), Err(Error::Invalid(_))));
    assert!(matches!(
        package.read_text("../outside"),
        Err(Error::Invalid(_))
    ));
    assert!(package.list().is_err());
}

#[test]
fn large_skill_can_be_inspected_downloaded_and_reimported() {
    let fixture = Fixture::new();
    let base = fixture.package("project-notes", Some(7));
    let markdown = format!(
        "---\nname: project-notes\ndescription: {}\n---\n{}",
        "s".repeat(65_537),
        "x".repeat(2_097_153)
    );
    fs::write(base.join("SKILL.md"), &markdown).unwrap();
    let path = format!("{}extra.txt", "long-folder/".repeat(90));
    fs::create_dir_all(base.join(&path).parent().unwrap()).unwrap();
    fs::write(base.join(&path), "nested").unwrap();
    for index in 0..4_001 {
        fs::write(base.join(format!("note-{index}")), []).unwrap();
    }
    let package = fixture.library().package("project-notes", Some(7)).unwrap();
    assert_eq!(
        package.read_text("SKILL.md").unwrap().content.len(),
        markdown.len()
    );
    assert_eq!(package.read_text(&path).unwrap().content, "nested");
    let status = fixture.library().inspect("project-notes", Some(7));
    assert!(status.valid);
    assert_eq!(status.file_count, 4_003);
    let bytes = crate::app::skill::archives::make_download("project-notes", &package).unwrap();
    let contents = crate::app::skill::archives::read_upload("notes.zip", bytes).unwrap();
    assert_eq!(contents.len(), 4_003);
    assert_eq!(contents["SKILL.md"].len(), markdown.len());
    assert_eq!(contents[&path], b"nested");
}

#[test]
fn inspection_keeps_invalid_and_missing_packages_distinct() {
    let fixture = Fixture::new();
    let library = fixture.library();
    let missing = library.inspect("missing", None);
    assert!(!missing.available && !missing.valid);
    let home = fixture.package("notes", None);
    fs::write(
        home.join("SKILL.md"),
        "---\nname: another\ndescription: Notes\n---\n",
    )
    .unwrap();
    let invalid = library.inspect("notes", None);
    assert!(invalid.available && !invalid.valid);
    assert_eq!(invalid.file_count, 1);
    fs::write(
        home.join("SKILL.md"),
        "---\nname: notes\ndescription: Notes\n---\n",
    )
    .unwrap();
    let valid = library.inspect("notes", None);
    assert!(valid.available && valid.valid);
    assert_eq!(valid.description.as_deref(), Some("Notes"));
}

#[test]
fn failed_or_cancelled_catalogue_change_restores_previous_package() {
    let fixture = Fixture::new();
    let library = fixture.library();
    let first = fixture.package("notes", None);
    fs::write(first.join("SKILL.md"), "old instructions").unwrap();
    let input =
        super::super::archives::Files::from([("SKILL.md".to_string(), b"future content".to_vec())]);
    let pending = library.publish("notes", None, input, true).unwrap();
    assert_eq!(
        fs::read_to_string(first.join("SKILL.md")).unwrap(),
        "future content"
    );
    drop(pending);
    assert_eq!(
        fs::read_to_string(first.join("SKILL.md")).unwrap(),
        "old instructions"
    );
    let remove = library.remove("notes", None).unwrap().unwrap();
    assert!(!first.exists());
    drop(remove);
    assert_eq!(
        fs::read_to_string(first.join("SKILL.md")).unwrap(),
        "old instructions"
    );
}

#[test]
fn ownership_restart_restores_or_commits_and_preserves_a_changed_destination() {
    use super::ownership::{Direction, Marker};

    let fixture = Fixture::new();
    let library = fixture.library();
    let source = fixture.package("old-notes", None);
    let markdown = "---\nname: old-notes\ndescription: Notes\n---\nBody unchanged.\n";
    fs::write(source.join("SKILL.md"), markdown).unwrap();
    fs::create_dir(source.join("file")).unwrap();
    fs::write(source.join("file-2"), "first").unwrap();
    fs::write(source.join("file/item"), "second").unwrap();
    let restart = || {
        let files = library
            .package("old-notes", None)
            .unwrap()
            .snapshot()
            .unwrap();
        let marker = Marker::new(
            Uuid::new_v4(),
            14,
            8,
            "old-notes".into(),
            "new-notes".into(),
            Direction::Assign,
            None,
        );
        library
            .prepare_ownership(marker, files)
            .unwrap();
        let markers = library.pending_ownership().unwrap();
        assert_eq!(markers.len(), 1);
        markers.into_iter().next().unwrap()
    };
    let marker = restart();
    assert!(!source.exists());
    let new = library
        .package("new-notes", Some(8))
        .unwrap()
        .read_text("SKILL.md")
        .unwrap()
        .content;
    assert!(new.ends_with("---\nBody unchanged.\n"));
    assert!(library.inspect("new-notes", Some(8)).valid);
    library.finalize_ownership(&marker, false, false).unwrap();
    assert_eq!(
        fs::read_to_string(source.join("SKILL.md")).unwrap(),
        markdown
    );
    assert!(library.package("new-notes", Some(8)).is_err());
    let marker = restart();
    let target = fixture.path().join(".personal/8/new-notes");
    fs::write(target.join("file-2"), "newest report").unwrap();
    assert!(matches!(
        library.finalize_ownership(&marker, false, false),
        Err(Error::Conflict(_))
    ));
    assert!(
        fixture
            .path()
            .join(format!(
                ".staging/releases/{}/original/SKILL.md",
                marker.operation
            ))
            .exists()
    );
    assert_eq!(
        fs::read_to_string(target.join("file-2")).unwrap(),
        "newest report"
    );
    library.finalize_ownership(&marker, true, false).unwrap();
    library.finalize_ownership(&marker, true, false).unwrap();
    assert!(library.pending_ownership().unwrap().is_empty());
    assert!(library.inspect("new-notes", Some(8)).valid);
    assert!(!source.exists());
}

#[test]
fn interrupted_python_release_restores_personal_package_without_a_receipt() {
    // Synthetic state and tree digest from Python storage.prepare_ownership_release.
    // The sibling "extra-2" sorts differently by pathname and by path components.
    let fixture = Fixture::new();
    let library = fixture.library();
    let operation = "00000000-0000-0000-0000-000000000022";
    let journal = fixture.path().join(".staging/releases").join(operation);
    let original = journal.join("original");
    let target = fixture.package("legacy-guide", None);
    for tree in [&original, &target] {
        fs::create_dir_all(tree.join("extra")).unwrap();
        fs::write(
            tree.join("SKILL.md"),
            "---\nname: legacy-guide\ndescription: Synthetic\n---\n",
        )
        .unwrap();
        fs::write(tree.join("extra/notes"), [0, 0xff]).unwrap();
        fs::write(tree.join("extra-2"), "hello").unwrap();
    }
    let marker = serde_json::json!({
        "operation":operation,"skill_id":17,"owner":12,"code":"legacy-guide",
        "target_code":"legacy-guide","direction":"release","source_owner":12,
        "digest":"28f1c49b3037e927e025593553c703bbd81980bf0c342ff517ff5058e273f875",
    });
    fs::write(journal.join("state.json"), marker.to_string()).unwrap();
    let markers = library.pending_ownership().unwrap();
    assert_eq!(markers.len(), 1);
    library
        .finalize_ownership(&markers[0], false, false)
        .unwrap();
    assert!(!target.exists());
    assert!(!journal.exists());
    assert!(library.inspect("legacy-guide", Some(12)).valid);
    let package = library.package("legacy-guide", Some(12)).unwrap();
    assert_eq!(package.read_limit("extra/notes", 2).unwrap(), [0, 0xff]);
}
