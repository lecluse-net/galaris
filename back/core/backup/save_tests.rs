use std::io::Read;
use std::os::unix::fs::symlink;
use std::time::{Duration, UNIX_EPOCH};

use super::*;

#[test]
fn rejected_archive_paths_leave_the_data_tree_and_existing_backup_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    fs::create_dir(&data).unwrap();
    let alias = root.path().join("alias");
    symlink(&data, &alias).unwrap();
    let mut diagnostic = Vec::new();
    let archive = root.path().join("previous.tar.gz");
    fs::write(&archive, b"preserve existing backup").unwrap();
    for (target, source, needle) in [
        (archive.as_path(), data.as_path(), "already exists"),
        (root.path().join("next.tar.gz").as_path(), alias.as_path(), "real directory"),
        (alias.join("uncreated/nested/out.tar.gz").as_path(), data.as_path(), "outside /data"),
    ] {
        let error = save(target, source, Path::new("not-consumed"), &mut diagnostic).unwrap_err();
        assert!(error.to_string().contains(needle), "{error}");
    }
    assert!(!data.join("uncreated").exists());
    assert_eq!(fs::read(archive).unwrap(), b"preserve existing backup");
    assert!(diagnostic.is_empty());
}

#[test]
fn writer_emits_exact_pax_names_metadata_links_and_only_the_documented_exclusion() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    fs::create_dir_all(data.join("files")).unwrap();
    fs::create_dir_all(data.join("nested/files")).unwrap();
    fs::write(data.join("files/excluded"), b"outside").unwrap();
    fs::write(data.join("nested/files/included"), b"inside").unwrap();
    let name = format!("a-{}\nsource", "historical-".repeat(12));
    let original = data.join(&name);
    fs::write(&original, b"same inode").unwrap();
    fs::set_permissions(&original, Permissions::from_mode(0o641)).unwrap();
    let pre_epoch = UNIX_EPOCH - Duration::from_millis(250);
    File::open(&original).unwrap().set_times(fs::FileTimes::new().set_modified(pre_epoch)).unwrap();
    fs::hard_link(&original, data.join("z-hard")).unwrap();
    symlink("/data/files/original\nlink", data.join("z-symbolic")).unwrap();
    let archive = root.path().join("data.tar");
    capture_data(&archive, &data).unwrap();
    let mut tar = tar::Archive::new(File::open(archive).unwrap());
    let mut paths = Vec::new();
    for entry in tar.entries().unwrap() {
        let mut entry = entry.unwrap();
        let path = entry.path_bytes().into_owned();
        if path == name.as_bytes() {
            assert_eq!(entry.header().mode().unwrap(), 0o641);
            assert_eq!(entry.header().uid().unwrap(), u64::from(original.metadata().unwrap().uid()));
            let mtime = entry.pax_extensions().unwrap().unwrap().map(Result::unwrap)
                .find(|attribute| attribute.key_bytes() == b"mtime").unwrap();
            assert_eq!(mtime.value_bytes(), b"-0.250000000");
            let mut archived = Vec::new();
            entry.read_to_end(&mut archived).unwrap();
            assert_eq!(archived, b"same inode");
        } else if path == b"z-hard" {
            assert!(entry.header().entry_type().is_hard_link());
            assert_eq!(entry.link_name_bytes().unwrap().as_ref(), name.as_bytes());
        } else if path == b"z-symbolic" {
            assert_eq!(entry.link_name_bytes().unwrap().as_ref(), b"/data/files/original\nlink");
        }
        paths.push(path);
    }
    assert_eq!(paths, [name.into_bytes(), b"nested".to_vec(), b"nested/files".to_vec(),
        b"nested/files/included".to_vec(), b"z-hard".to_vec(), b"z-symbolic".to_vec()]);
}
