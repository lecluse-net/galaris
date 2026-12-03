use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::process::Command;

use flate2::read::GzDecoder;

use super::*;

const OLD_MASTER: &str = "synthetic-restore-old-key-0123456789";
const OLD_AUTH: &str = "synthetic-restore-old-auth-0123456789";
const TARGET_MASTER: &str = "synthetic-restore-target-key-0123456789";
const TARGET_AUTH: &str = "synthetic-restore-target-auth-0123456789";
const PASSWORD: &str = "synthetic-restore-fixture-password-0123456789";

fn sql(database: &str, sql: &str) -> String {
    let response = Command::new("psql")
        .env("PGHOST", "127.0.0.1").env("PGUSER", "backup_probe").env("PGPASSWORD", PASSWORD)
        .args(["-X", "--no-password", "--set", "ON_ERROR_STOP=1", "-At", "--dbname", database, "--command", sql])
        .output().unwrap();
    assert!(response.status.success(), "a disposable PostgreSQL fixture query failed");
    String::from_utf8(response.stdout).unwrap().trim().to_owned()
}

fn oid(database: &str) -> u64 {
    sql("postgres", &format!("SELECT oid FROM pg_database WHERE datname={}", literal(database)))
        .parse().unwrap()
}

fn generated(prefix: &str) -> Vec<String> {
    sql("postgres", &format!("SELECT datname FROM pg_database WHERE left(datname,{})={}",
        prefix.len(), literal(prefix))).lines().map(str::to_owned).collect()
}

fn recovery(parent: &Path) -> Vec<PathBuf> {
    fs::read_dir(parent).unwrap().map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("before-restore-"))
        .collect()
}

fn assert_recovery_contains_installed_keys(path: &Path) {
    let input = GzDecoder::new(fs::File::open(path).unwrap());
    let mut tar = tar::Archive::new(input);
    for member in tar.entries().unwrap() {
        let mut member = member.unwrap();
        if member.path_bytes().as_ref() == b"secrets.json" {
            let mut raw = Vec::new();
            member.read_to_end(&mut raw).unwrap();
            let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            assert!(value["ENCRYPTION_MASTER_KEY"] == OLD_MASTER && value["AUTH_SECRET_KEY"] == OLD_AUTH);
            return;
        }
    }
    panic!("recovery archive must contain its old installation secrets");
}

#[test]
#[ignore = "requires the isolated PostgreSQL and private paths from the restore phase harness"]
fn operator_restore_preserves_data_and_rolls_back_named_phases() {
    let scenario = std::env::var("GALARIS_BACKUP_RESTORE_FIXTURE").expect("restore fixture scenario");
    assert!(matches!(scenario.as_str(), "key" | "dump" | "files" | "rename" | "commit" | "cleanup" | "rollback" | "success"));
    let database = format!("restore_fixture_{scenario}");
    assert_eq!(std::env::var("POSTGRES_DB").unwrap(), database);
    let root = Path::new("/fixture");
    let case = root.join(&scenario);
    let archive = case.join("incoming.tar.gz");
    let config = case.join("current.env");
    let data = case.join("data");
    let current_file = data.join("skills/current");
    let outside = data.join("files/rsync");
    let current_metadata = current_file.metadata().unwrap();
    let old_inode = current_metadata.ino();
    let rsync_inode = outside.metadata().unwrap().ino();
    let old_database = oid(&database);
    assert_eq!(sql(&database, "SELECT label FROM public.restore_marker"), "current fixture");
    let mut diagnostics = Vec::new();
    let result = restore_with(&archive, &data, &config, &mut diagnostics, |point| {
        match (scenario.as_str(), point) {
            ("dump", Point::BeforeRestoreDump) => {
                let databases = generated("galaris_restore_");
                let [staged] = databases.as_slice() else { panic!("expected one disposable staging database"); };
                sql(staged, "CREATE TABLE public.restore_marker (label text)");
            }
            ("files", Point::BeforeFirstNewFile) => return Err(Error::new("Synthetic failure after moving old files")),
            ("rename", Point::BeforeDatabaseRename) => {
                assert_eq!(sql("postgres", &format!("SELECT datallowconn FROM pg_database WHERE oid={old_database}")), "f");
                return Err(Error::new("Synthetic failure before the database rename"));
            }
            ("commit", Point::AfterDatabaseCommit) => {
                assert_ne!(oid(&database), old_database);
                assert_eq!(sql(&database, "SELECT label FROM public.restore_marker"), "archive fixture");
                return Err(Error::new("Synthetic lost acknowledgment after commit"));
            }
            ("cleanup", Point::BeforeCleanup) => return Err(Error::new("Synthetic cleanup failure after commit")),
            ("rollback", Point::BeforeFirstNewFile) => {
                // Simulate an unexpected concurrent writer. An independent
                // filesystem failure must not overwrite those new bytes.
                fs::write(data.join("skills"), b"synthetic collision").unwrap();
                return Err(Error::new("Synthetic primary failure before rollback"));
            }
            _ => (),
        }
        Ok(())
    });
    let diagnostics = String::from_utf8(diagnostics).unwrap();
    let error = result.as_ref().err().map(ToString::to_string).unwrap_or_default();
    for secret in [OLD_MASTER, OLD_AUTH, TARGET_MASTER, TARGET_AUTH, PASSWORD] {
        assert!(!diagnostics.contains(secret) && !error.contains(secret), "exposed fixture secret");
    }
    assert_eq!(fs::read(&outside).unwrap(), b"independent rsync bytes");
    assert_eq!(outside.metadata().unwrap().ino(), rsync_inode);
    assert_eq!(fs::read(&config).unwrap(), b"current installation configuration\n");
    let backups = recovery(&case);
    let swaps = fs::read_dir(&data).unwrap().map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with(".galaris-restore-"))
        .collect::<Vec<_>>();
    if scenario == "key" {
        assert!(error.contains("Encryption key differs"), "{error}");
        assert!(backups.is_empty() && diagnostics.is_empty());
    } else {
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].metadata().unwrap().mode() & 0o777, 0o600);
        assert_recovery_contains_installed_keys(&backups[0]);
        assert!(diagnostics.contains("Recovery archive:"));
    }
    match scenario.as_str() {
        "success" | "cleanup" => {
            if scenario == "success" {
                assert_eq!(result.unwrap(), backups[0]);
                assert!(generated("galaris_previous_").is_empty() && swaps.is_empty());
            } else {
                assert!(error.contains("Restoration completed but cleanup failed"), "{error}");
                assert_eq!(generated("galaris_previous_").len(), 1);
                assert_eq!(swaps.len(), 1);
                assert_eq!(swaps[0].join("old/skills/current").metadata().unwrap().ino(), old_inode);
            }
            assert_ne!(oid(&database), old_database);
            assert_eq!(sql(&database, "SELECT label FROM public.restore_marker"), "archive fixture");
            let restored = data.join("skills/{}\narchive".replace("{}", &"données-".repeat(15)));
            let metadata = restored.metadata().unwrap();
            assert_eq!(fs::read(&restored).unwrap(), b"archive fixture bytes");
            assert_eq!(metadata.mode() & 0o777, 0o641);
            assert_eq!(metadata.mtime(), 1_712_345_678);
            assert!(metadata.mtime_nsec().abs_diff(123_456_000) < 1_000);
            assert_eq!((metadata.uid(), metadata.gid()), (current_metadata.uid(), current_metadata.gid()));
            assert_eq!(metadata.ino(), data.join("skills/z-hard").metadata().unwrap().ino());
            assert_eq!(data.join("symlink").read_link().unwrap(), Path::new("/data/files/original\nlink"));
            assert!(!current_file.exists());
        }
        "rollback" => {
            assert!(error.contains("Synthetic primary failure"));
            assert!(diagnostics.contains("Restoration rollback failed"));
            assert_eq!(oid(&database), old_database);
            assert_eq!(sql(&database, "SELECT label FROM public.restore_marker"), "current fixture");
            assert_eq!(swaps.len(), 1);
            assert_eq!(swaps[0].join("old/skills/current").metadata().unwrap().ino(), old_inode);
            assert_eq!(generated("galaris_restore_").len(), 1);
            assert_eq!(fs::read(data.join("skills")).unwrap(), b"synthetic collision");
        }
        _ => {
            assert_eq!(oid(&database), old_database);
            assert_eq!(sql(&database, "SELECT label FROM public.restore_marker"), "current fixture");
            assert_eq!(sql("postgres", &format!("SELECT datallowconn FROM pg_database WHERE oid={old_database}")), "t");
            assert_eq!(fs::read(&current_file).unwrap(), b"current fixture bytes");
            assert_eq!(current_file.metadata().unwrap().ino(), old_inode);
            assert!(swaps.is_empty() && generated("galaris_restore_").is_empty() && generated("galaris_previous_").is_empty());
            if scenario == "dump" {
                assert!(error.contains("pg_restore failed") && error.contains("restore_marker"), "{error}");
            } else if scenario == "commit" {
                assert!(error.contains("lost acknowledgment after commit"), "{error}");
            } else if scenario != "key" {
                assert!(error.contains("Synthetic failure"), "{error}");
            }
        }
    }
    assert!(!fs::read_dir(&case).unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with(".galaris-restore-")));
}
