use super::*;
use std::os::unix::fs::symlink;

#[test]
fn python_upgrade_requires_the_original_files_and_preserves_owned_directories() {
    let base = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&base).unwrap();
    let meta = fs::metadata(&base).unwrap();
    let init = || {
        prepare(
            &base,
            super::super::CATALOGUE,
            (meta.uid(), meta.gid()),
            true,
        )
    };
    assert!(init().is_err());
    fs::create_dir(base.join(".galaris-volume")).unwrap();
    assert!(init().is_err());
    assert!(!base.join("files").exists());
    fs::create_dir(base.join("files")).unwrap();
    fs::write(base.join("files/example"), "synthetic").unwrap();
    init().unwrap();
    let lock = fs::metadata(base.join("chat/.capacity.lock")).unwrap();
    init().unwrap();
    assert_eq!(
        lock.ino(),
        fs::metadata(base.join("chat/.capacity.lock"))
            .unwrap()
            .ino()
    );
    assert_eq!(fs::read(base.join("files/example")).unwrap(), b"synthetic");
    assert_eq!(
        fs::metadata(base.join("runs")).unwrap().mode() & 0o777,
        0o700
    );
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn data_roots_are_idempotent_and_reject_links() {
    let base = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&base).unwrap();
    let owner = fs::metadata(&base).unwrap();
    let init = || {
        prepare(
            &base,
            super::super::CATALOGUE,
            (owner.uid(), owner.gid()),
            false,
        )
    };
    init().unwrap();
    let lock = base.join("chat/.capacity.lock");
    let runs = base.join("runs");
    assert_eq!(fs::metadata(&runs).unwrap().mode() & 0o777, 0o700);
    fs::write(runs.join("retained"), "private").unwrap();
    let before = fs::metadata(&lock).unwrap();
    init().unwrap();
    assert_eq!(
        fs::read_to_string(runs.join("retained")).unwrap(),
        "private"
    );
    fs::rename(&runs, base.join("displaced")).unwrap();
    symlink("displaced", &runs).unwrap();
    assert!(init().is_err());
    fs::remove_file(&runs).unwrap();
    prepare_runs(&directory(&base).unwrap(), (owner.uid(), owner.gid())).unwrap();
    let after = fs::metadata(&lock).unwrap();
    assert_eq!(before.ino(), after.ino());
    assert_eq!(after.mode() & 0o777, 0o600);
    fs::remove_file(&lock).unwrap();
    symlink("other", &lock).unwrap();
    assert!(init().is_err());
    fs::remove_file(&lock).unwrap();
    fs::remove_dir(base.join("files")).unwrap();
    symlink("memory", base.join("files")).unwrap();
    assert!(init().is_err());
    fs::remove_dir_all(&base).unwrap();
}
