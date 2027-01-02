use super::*;
use crate::{
    app::process::journey_ports::process_directory,
    core::{database, settings::Settings},
};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::PathBuf};

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
    }
}

async fn call(
    tx: &mut Tx<'_>,
    agent: i32,
    name: &str,
    args: Value,
) -> Result<Value, CapabilityError> {
    process_directory::read(tx, agent, name, args.as_object().unwrap().clone()).await.map_err(Into::into)
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
async fn postgres_process_directory_attachments_page_verify_bytes_and_recheck_grants()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    let env = Settings::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    let (owner, viewer, run, share) = super::super::runs::fixture(&mut tx).await?;
    sqlx::query("UPDATE process_runs SET status='success',finished_at=now() WHERE id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await?;

    let root = storage::configured_file_root().expect("disposable managed store root");
    fs::create_dir_all(&root)?;
    let marker = root.join(".store-uuid");
    let current = if marker.try_exists()? {
        Some(Uuid::parse_str(fs::read_to_string(&marker)?.trim())?)
    } else {
        None
    };
    sqlx::query(
        "INSERT INTO file_stores(id,code) VALUES($1,'disk') ON CONFLICT(code) DO NOTHING",
    )
    .bind(current.unwrap_or_else(Uuid::new_v4))
    .execute(&mut *tx)
    .await?;
    let store: Uuid = sqlx::query_scalar("SELECT id FROM file_stores WHERE code='disk'")
        .fetch_one(&mut *tx)
        .await?;
    let _marker = if let Some(current) = current {
        assert_eq!(current, store);
        None
    } else {
        fs::File::create_new(&marker)?.write_all(store.to_string().as_bytes())?;
        Some(Temporary(marker))
    };

    let folder = format!("galaris://processes/runs/{run}/attachments/");
    let small = Uuid::new_v4();
    let large = Uuid::new_v4();
    let unrelated = Uuid::new_v4();
    let uri = format!("{folder}{small}");
    let bytes = b"Synthetic report";
    let digest = hex::encode(Sha256::digest(bytes));
    let path = root.join(storage::file_key(small));
    fs::create_dir_all(path.parent().unwrap())?;
    fs::File::create_new(&path)?.write_all(bytes)?;
    let _file = Temporary(path);
    let payload = vec![b'a'; 1_048_577];
    let path = root.join(storage::file_key(large));
    fs::create_dir_all(path.parent().unwrap())?;
    fs::File::create_new(&path)?.write_all(&payload)?;
    let _large_file = Temporary(path);
    let large_digest = hex::encode(Sha256::digest(&payload));
    for (file, position, size, link) in [
        (unrelated, 0, 10, format!("file://{unrelated}")),
        (large, 2, payload.len() as i64, format!("{folder}{large}")),
        (small, 1, bytes.len() as i64, uri.clone()),
    ] {
        sqlx::query(
            "WITH stored AS (
            INSERT INTO files(id,name,media_type,size_bytes,sha256,backend,storage_key)
            VALUES($1,'report.txt','text/plain',$2,$3,'disk',$4) RETURNING id)
            INSERT INTO process_run_files(id,run_id,file_id,uri,position,origin_uri)
            SELECT gen_random_uuid(),$5,id,$6,$7,'private-synthetic' FROM stored",
        )
        .bind(file)
        .bind(size)
        .bind(if file == large {
            &large_digest
        } else {
            &digest
        })
        .bind(storage::file_key(file))
        .bind(run)
        .bind(link)
        .bind(position)
        .execute(&mut *tx)
        .await?;
    }

    let first = call(
        &mut tx,
        viewer,
        "file_list",
        json!({"uri":folder,"max_entries":1}),
    )
    .await?;
    assert_eq!(first["entries"][0]["uri"], uri);
    assert!(first["next_cursor"].is_string());
    let next = call(
        &mut tx,
        viewer,
        "file_list",
        json!({"uri":folder,"max_entries":1,"cursor":first["next_cursor"]}),
    )
    .await?;
    assert_eq!(next["entries"][0]["uri"], format!("{folder}{large}"));
    assert_eq!(next["truncated"], false);
    let info = call(&mut tx, viewer, "file_info", json!({"uri":uri})).await?;
    assert_eq!(info["name"], "report.txt");
    assert_eq!(info["size"], bytes.len());
    assert_eq!(info["media_type"], "text/plain");
    assert!(!info.to_string().contains("private-synthetic"));
    let read = call(&mut tx, viewer, "file_read", json!({"uri":uri})).await?;
    assert_eq!(read["content"], "Synthetic report");
    assert_eq!(
        fetch(&mut tx, owner, run, small, false).await?.0["checksum"],
        digest
    );
    assert_eq!(
        fetch(&mut tx, viewer, run, unrelated, false).await,
        Err(CapabilityError::Forbidden)
    );
    assert_eq!(
        fetch(&mut tx, viewer, run, large, true).await?.1.unwrap(),
        payload
    );

    sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&mut *tx)
        .await?;
    for (name, target) in [
        ("file_list", &folder),
        ("file_info", &uri),
        ("file_read", &uri),
    ] {
        assert_eq!(
            call(&mut tx, viewer, name, json!({"uri":target})).await,
            Err(CapabilityError::Forbidden)
        );
    }
    assert_eq!(
        fetch(&mut tx, owner, run, small, true).await?.1.as_deref(),
        Some(bytes.as_slice())
    );
    sqlx::query("UPDATE files SET sha256=repeat('0',64) WHERE id=$1")
        .bind(small)
        .execute(&mut *tx)
        .await?;
    assert!(fetch(&mut tx, owner, run, small, true).await.is_err());
    sqlx::query("UPDATE process_run_files SET deleted_at=now() WHERE file_id=$1")
        .bind(small)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, owner, run, small, false).await,
        Err(CapabilityError::Forbidden)
    );
    assert_eq!(list(&mut tx, owner, run, 0, 50).await?.len(), 1);
    tx.rollback().await?;
    Ok(())
}
