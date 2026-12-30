use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use tar::{Builder, EntryType, Header};

#[test]
fn native_backup_preserves_links_and_excludes_only_the_separate_files_tree() -> Result<()> {
    workspace(&env::temp_dir(), "fixture", |dir| {
        let data = dir.join("data");
        let archive = dir.join("data.tar");
        let restored = dir.join("restored");
        fs::create_dir_all(data.join("files"))?;
        fs::write(data.join("files/separate"), "external")?;
        fs::create_dir_all(data.join("nested/files"))?;
        let source = data.join("nested/files/.private");
        fs::write(&source, "retained")?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600))?;
        fs::hard_link(&source, data.join("link"))?;
        symlink("/data/files/separate", data.join("reference"))?;
        archive::pack(&data, &archive, &partial())?;
        assert!(archive::pack(&data, &archive, &partial()).is_err());
        assert_eq!(archive.metadata()?.mode() & 0o777, 0o600);
        archive::extract(&archive, &restored, &partial())?;
        assert!(!restored.join("files").exists());
        assert_eq!(
            fs::read_link(restored.join("reference"))?,
            Path::new("/data/files/separate")
        );
        let target = restored.join("nested/files/.private");
        assert_eq!(fs::read_to_string(&target)?, "retained");
        assert_eq!(target.metadata()?.mode() & 0o777, 0o600);
        assert_eq!(
            target.metadata()?.ino(),
            restored.join("link").metadata()?.ino()
        );
        Ok(())
    })
}

#[test]
fn private_runs_restore_after_replay_expiry_and_reject_links() -> Result<()> {
    workspace(&env::temp_dir(), "fixture", |dir| {
        let data = dir.join("data");
        fs::create_dir(&data)?;
        let runs = data.join("runs");
        let run = runs.join(Uuid::new_v4().to_string());
        fs::DirBuilder::new().mode(0o700).recursive(true).create(&run)?;
        let attempt = Uuid::new_v4();
        let hash = hex::encode(Sha256::digest(b"retained"));
        let result_name = format!("{attempt}.{hash}.result.json");
        let result = run.join(&result_name);
        let journal = run.join(format!("{attempt}.ndjson"));
        for (path, value) in [
            (run.join("input.json"), "input"),
            (journal.clone(), "expired"),
            (result.clone(), "retained"),
        ] {
            fs::write(&path, value)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
        fs::remove_file(journal)?;
        let archive = dir.join("data.tar");
        archive::pack(&data, &archive, &partial())?;
        let restored = dir.join("restored");
        archive::extract(&archive, &restored, &partial())?;
        let restored_run = restored.join(run.strip_prefix(&data).unwrap());
        assert_eq!(restored_run.metadata()?.mode() & 0o777, 0o700);
        assert_eq!(fs::read_to_string(restored_run.join("input.json"))?, "input");
        assert_eq!(fs::read_to_string(restored_run.join(result_name))?, "retained");
        assert_eq!(fs::read_dir(restored_run)?.count(), 2);

        fs::hard_link(&result, data.join("public"))?;
        assert!(archive::pack(&data, &dir.join("linked.tar"), &partial()).is_err());
        fs::remove_file(data.join("public"))?;
        symlink("input.json", run.join("redirect"))?;
        assert!(archive::pack(&data, &dir.join("redirect.tar"), &partial()).is_err());
        Ok(())
    })
}

#[test]
fn native_backup_rejects_unsafe_members_before_creating_destination() -> Result<()> {
    workspace(&env::temp_dir(), "fixture", |dir| {
        let source = dir.join("bad.tar");
        let dest = dir.join("destination");
        for (name, kind, target) in [
            ("anchor/child", EntryType::Symlink, "../"),
            ("anchor", EntryType::Regular, ""),
            ("./files/excluded", EntryType::Regular, ""),
            ("runs/input", EntryType::Regular, ""),
            ("another", EntryType::Link, "files/missing"),
            ("another", EntryType::Fifo, ""),
        ] {
            let mut tar = Builder::new(File::create(&source)?);
            for (file, ty, link) in [(name, EntryType::Regular, ""), ("anchor", kind, target)] {
                let mut header = Header::new_gnu();
                header.set_entry_type(ty);
                header.set_size(0);
                if !link.is_empty() {
                    header.set_link_name(link)?;
                }
                tar.append_data(&mut header, file, io::empty())?;
            }
            tar.finish()?;
            assert!(archive::extract(&source, &dest, &partial()).is_err(), "{name}");
            assert!(!dest.exists());
        }
        fs::write(&source, [])?;
        assert!(archive::extract(&source, &dest, &partial()).is_err());
        assert!(!dest.exists());
        Ok(())
    })
}

#[test]
fn native_backup_redacts_installed_credentials_and_rejects_connection_strings() -> Result<()> {
    let mut installed = Environment::from([
        ("ENCRYPTION_MASTER_KEY".into(), "demo_master_value".into()),
        ("POSTGRES_PASSWORD".into(), "demo_password".into()),
        ("POSTGRES_DB".into(), "sample".into()),
    ]);
    let postgres = postgres::Postgres::new(&installed)?;
    let error = postgres.redact("demo_master_value demo_password");
    assert!(!error.contains("demo_master_value"));
    assert!(!error.contains("demo_password"));
    let details = "x".repeat(8_001);
    let long = postgres.redact(&format!("demo_password {details} demo_master_value"));
    assert_eq!(long, format!("*** {details} ***"));
    installed.insert("POSTGRES_DB".into(), "dbname=sample".into());
    assert!(postgres::Postgres::new(&installed).is_err());
    Ok(())
}

fn partial() -> Selection {
    let mut selection = Selection::default();
    selection.exclude("files").unwrap();
    selection
}

#[test]
fn script_selection_controls_root_entries_and_rejects_traversal() -> Result<()> {
    workspace(&env::temp_dir(), "selection", |dir| {
        let data = dir.join("data");
        let archive = dir.join("data.tar");
        let restored = dir.join("restored");
        fs::create_dir_all(data.join("files/cache"))?;
        fs::write(data.join("cache"), "external")?;
        fs::write(data.join("local"), "external")?;
        let mut selection = Selection::default();
        for bad in ["", ".", "..", "/cache", "files/cache", "../cache"] {
            assert!(selection.exclude(bad).is_err());
        }
        selection.exclude("cache")?;
        selection.exclude("local")?;
        archive::pack(&data, &archive, &selection)?;
        archive::extract(&archive, &restored, &selection)?;
        assert!(restored.join("files/cache").is_dir());
        assert!(!restored.join("cache").exists());
        assert!(!restored.join("local").exists());
        Ok(())
    })
}
