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
        archive::pack(&data, &archive)?;
        assert!(archive::pack(&data, &archive).is_err());
        assert_eq!(archive.metadata()?.mode() & 0o777, 0o600);
        archive::extract(&archive, &restored)?;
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
fn native_backup_rejects_unsafe_members_before_creating_destination() -> Result<()> {
    workspace(&env::temp_dir(), "fixture", |dir| {
        let source = dir.join("bad.tar");
        let dest = dir.join("destination");
        for (name, kind, target) in [
            ("anchor/child", EntryType::Symlink, "../"),
            ("anchor", EntryType::Regular, ""),
            ("./files/excluded", EntryType::Regular, ""),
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
            assert!(archive::extract(&source, &dest).is_err(), "{name}");
            assert!(!dest.exists());
        }
        fs::write(&source, [])?;
        assert!(archive::extract(&source, &dest).is_err());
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
    installed.insert("POSTGRES_DB".into(), "dbname=sample".into());
    assert!(postgres::Postgres::new(&installed).is_err());
    Ok(())
}
