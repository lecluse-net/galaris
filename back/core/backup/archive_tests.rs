use std::io::Cursor;
use std::os::unix::fs::MetadataExt;

use flate2::{Compression, write::GzEncoder};
use serde_json::json;
use tar::{Builder, Header};

use super::*;

const KEY: &str = "synthetic-archive-key-use-only-in-tests";
const AUTH: &str = "synthetic-archive-auth-no-production-value";

fn append<W: Write>(builder: &mut Builder<W>, path: &str, kind: EntryType, link: Option<&str>, content: &[u8]) {
    let mut header = Header::new_ustar();
    header.set_mode(0o600);
    header.set_entry_type(kind);
    header.set_size(content.len() as u64);
    if let Some(link) = link { header.set_link_name(link).unwrap(); }
    builder.append_data(&mut header, path, Cursor::new(content)).unwrap();
}

fn inner(nodes: &[(&str, EntryType, Option<&str>)]) -> Vec<u8> {
    let mut builder = Builder::new(Vec::new());
    for (name, kind, link) in nodes {
        append(&mut builder, name, *kind, *link, if kind.is_file() { b"synthetic data" } else { b"" });
    }
    builder.into_inner().unwrap()
}

fn write_backup(path: &Path, data: &[u8], corrupt: Option<&str>) {
    let secret = serde_json::to_vec(&json!({"ENCRYPTION_MASTER_KEY":KEY,"AUTH_SECRET_KEY":AUTH})).unwrap();
    let payload: [(&str, &[u8]); 4] = [
        ("database.dump", b"This unit test verifies the archive, not PostgreSQL."),
        ("data.tar", data), ("configuration.env", b"POSTGRES_DB=synthetic"), ("secrets.json", &secret),
    ];
    let checksums: BTreeMap<_, _> = payload.iter().map(|(name, bytes)| (*name, format!("{:x}", Sha256::digest(bytes)))).collect();
    let manifest = serde_json::to_vec(&json!({"format":"galaris-backup","version":1,
        "excluded":["/data/files"],"postgres_version":"170007",
        "encryption_key_sha256":format!("{:x}", Sha256::digest(KEY)),"sha256":checksums})).unwrap();
    let mut outer = Builder::new(GzEncoder::new(File::create(path).unwrap(), Compression::fast()));
    for (name, bytes) in payload.into_iter().chain([(MANIFEST, manifest.as_slice())]) {
        append(&mut outer, name, EntryType::Regular, None, if Some(name) == corrupt { b"not the digested member" } else { bytes });
    }
    outer.into_inner().unwrap().finish().unwrap();
}

fn expect_refused(path: &Path, key: &str, message: &str) {
    let stage = workspace_for(path).unwrap();
    let result = VerifiedBackup::open(path, stage.path(), key).and_then(|backup| backup.stage_data());
    let error = result.unwrap_err().to_string();
    assert!(error.contains(message), "{error}");
    assert!(!error.contains(KEY) && !error.contains(AUTH));
    stage.close().unwrap();
}

#[test]
fn archive_stages_regular_files_and_link_leaves_without_touching_live_data() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("snapshot.tar.gz");
    let data = inner(&[
        ("nested/files/source", EntryType::Regular, None),
        ("nested/files/hard", EntryType::Link, Some("nested/files/source")),
        ("file-link", EntryType::Symlink, Some("/data/files/rsync-only")),
    ]);
    write_backup(&archive, &data, None);
    let stage = workspace_for(&archive).unwrap();
    assert_eq!(stage.path().metadata().unwrap().mode() & 0o777, 0o700);
    let opened = VerifiedBackup::open(&archive, stage.path(), KEY).unwrap();
    assert_eq!(opened.postgres_major(), 17);
    opened.stage_data().unwrap();
    let data = stage.path().join("data");
    let original = data.join("nested/files/source");
    assert_eq!(fs::read(&original).unwrap(), b"synthetic data");
    assert_eq!(original.metadata().unwrap().ino(), data.join("nested/files/hard").metadata().unwrap().ino());
    assert_eq!(fs::read_link(data.join("file-link")).unwrap(), Path::new("/data/files/rsync-only"));
    assert_eq!(fs::metadata(opened.dump_path()).unwrap().mode() & 0o777, 0o600);
    stage.close().unwrap();
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn archive_rejects_bad_key_checksum_link_and_duplicate_without_secrets() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("snapshot.tar.gz");
    let valid = inner(&[("file", EntryType::Regular, None)]);
    write_backup(&path, &valid, Some("data.tar"));
    expect_refused(&path, KEY, "Checksum mismatch: data.tar");
    write_backup(&path, &valid, None);
    expect_refused(&path, "incorrect key", "Encryption key differs");
    for (nodes, error) in [
        (vec![("files/excluded", EntryType::Regular, None)], "Unsafe data archive member"),
        (vec![("alias", EntryType::Symlink, Some("/data/files")), ("alias/child", EntryType::Regular, None)], "traverses a non-directory"),
        (vec![("file", EntryType::Link, Some("not-present"))], "Unsafe data archive hardlink"),
        (vec![("items/file", EntryType::Regular, None), ("items/file", EntryType::Regular, None)], "Unsafe duplicate data archive member"),
    ] {
        write_backup(&path, &inner(&nodes), None);
        expect_refused(&path, KEY, error);
    }
    let alias = root.path().join("symlinked-archive.tar.gz");
    symlink(path, &alias).unwrap();
    expect_refused(&alias, KEY, "open regular backup archive");
    assert!(data_path(b"../synthetic").is_err());
    assert!(data_path(b"/synthetic").is_err());
}

#[test]
fn pax_lengths_preserve_literal_newlines_in_paths_and_link_targets() {
    let root = tempfile::tempdir().unwrap();
    let backup = root.path().join("snapshot.tar.gz");
    let name = format!("nested/{}\nsource", "synthetic-".repeat(12));
    let absolute_link = format!("/data/files/{}\nleaf", "synthetic-".repeat(12));
    let mut files = Builder::new(Vec::new());
    files.append_pax_extensions([("path", name.as_bytes())]).unwrap();
    append(&mut files, "truncated-name", EntryType::Regular, None, b"preserved PAX data");
    files.append_pax_extensions([("linkpath", name.as_bytes())]).unwrap();
    append(&mut files, "hard", EntryType::Link, Some("truncated-name"), b"");
    files.append_pax_extensions([("linkpath", absolute_link.as_bytes())]).unwrap();
    append(&mut files, "symbolic", EntryType::Symlink, Some("/data/files"), b"");
    write_backup(&backup, &files.into_inner().unwrap(), None);
    let stage = workspace_for(&backup).unwrap();
    VerifiedBackup::open(&backup, stage.path(), KEY).unwrap().stage_data().unwrap();
    let staged = stage.path().join("data");
    let exact = staged.join(name);
    assert_eq!(fs::read(&exact).unwrap(), b"preserved PAX data");
    assert!(!staged.join("truncated-name").exists());
    assert_eq!(exact.metadata().unwrap().ino(), staged.join("hard").metadata().unwrap().ino());
    assert_eq!(fs::read_link(staged.join("symbolic")).unwrap(), Path::new(&absolute_link));
}

#[test]
fn malformed_pax_length_is_not_replaced_by_the_original_header() {
    let root = tempfile::tempdir().unwrap();
    let backup = root.path().join("snapshot.tar.gz");
    let mut files = Builder::new(Vec::new());
    append(&mut files, "PaxHeader", EntryType::XHeader, None, b"7 mtime=1\n");
    append(&mut files, "otherwise-valid", EntryType::Regular, None, b"not published");
    write_backup(&backup, &files.into_inner().unwrap(), None);
    let stage = workspace_for(&backup).unwrap();
    let parsed = VerifiedBackup::open(&backup, stage.path(), KEY).unwrap();
    assert!(parsed.stage_data().is_err());
    assert!(!stage.path().join("data").exists());
}
