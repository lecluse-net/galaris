//! An attachment is a resource of its native run. Neither a known file UUID
//! nor the source URI stored on an import grants access to the underlying file.

use crate::{app::harness::contracts::InferenceError, core::storage};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow)]
struct Attachment {
    id: Uuid,
    uri: String,
    name: String,
    media_type: String,
    size: i64,
    checksum: String,
    storage_key: String,
}

impl Attachment {
    fn metadata(self) -> Value {
        json!({"uri":self.uri,"name":self.name,"size":self.size,
            "media_type":self.media_type,"checksum":self.checksum})
    }
}

/// A Chat result can name an attachment only while both the launching agent
/// and the original human participant can still read this exact run.
pub(crate) async fn reply_names(
    tx: &mut Tx<'_>,
    run: Uuid,
    agent: i32,
    user: i32,
    files: &[Uuid],
) -> Result<Vec<(String, String)>, InferenceError> {
    use super::{LOCKED_NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let rights = crate::core::authorize::lock_granted_codes_in(tx, user, None,
        &["PROCESS_READ","PROCESS_EDIT","PROCESS_ADMIN","AGENT_MANAGE_ALL"])
        .await.map_err(super::storage)?;
    if !["PROCESS_READ","PROCESS_EDIT","PROCESS_ADMIN"].iter().any(|key| rights.contains(*key)) {
        return Ok(Vec::new());
    }
    let allowed = sqlx::query_scalar::<_, bool>(&format!(
        "{PRINCIPALS}
         SELECT {LOCKED_NATIVE_ACL} FROM public.process_runs r
         JOIN public.process_definitions d ON d.id=r.process_id {SHARE_CONFIG}
         WHERE r.id=$1 AND r.requester_user_id=$2 AND r.deleted_at IS NULL
           AND r.launcher_agent_id=$6 AND r.engine_code='galaris' AND r.status='success'
           AND d.deleted_at IS NULL AND d.code IS NOT NULL FOR SHARE OF r,d"
    )).bind(run).bind(user).bind(rights.contains("AGENT_MANAGE_ALL"))
        .bind(None::<i32>).bind(rights.contains("PROCESS_ADMIN")).bind(agent)
        .fetch_optional(&mut **tx).await.map_err(super::storage)?;
    if allowed != Some(true) {
        return Ok(Vec::new());
    }
    Ok(selected(tx, agent, run, Some(files), 0, files.len() as i64)
        .await?.into_iter().map(|item| (item.uri, item.name)).collect())
}

async fn selected(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    files: Option<&[Uuid]>,
    offset: i64,
    limit: i64,
) -> Result<Vec<Attachment>, InferenceError> {
    super::runs::authorize(tx, agent, run).await?;
    let delegation = crate::app::services::process_administration_sql().replace("$1", "$5");
    let rows=sqlx::query_as::<_,Attachment>(&format!(
        r#"SELECT f.id,l.uri,f.name,f.media_type,f.size_bytes AS size,f.sha256 AS checksum,f.storage_key
           FROM public.process_run_files l JOIN public.files f ON f.id=l.file_id
           JOIN public.process_runs r ON r.id=l.run_id
           CROSS JOIN LATERAL ({delegation}) permission
           WHERE l.run_id=$1 AND ($2::uuid[] IS NULL OR f.id=ANY($2))
             AND (permission.delegated OR EXISTS (SELECT FROM public.file_agent_access rights
                  WHERE rights.file_id=f.id AND rights.agent_id=$5 AND rights.in_process))
             AND l.uri COLLATE "C"='galaris://processes/runs/'||l.run_id::text||'/attachments/'||f.id::text
             AND l.deleted_at IS NULL AND f.deleted_at IS NULL AND f.purged_at IS NULL
             AND f.backend='disk'
           ORDER BY l.position,l.created_at,l.id LIMIT $3 OFFSET $4 FOR SHARE OF l,f"#))
        .bind(run).bind(files).bind(limit).bind(offset).bind(agent)
        .fetch_all(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if rows
        .iter()
        .any(|row| row.storage_key != storage::file_key(row.id))
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(rows)
}

pub(crate) async fn authorize_observation(
    tx: &mut Tx<'_>, agent: i32, run: Uuid, files: &[Uuid],
) -> Result<(), InferenceError> {
    let count = i64::try_from(files.len()).map_err(|_| InferenceError::Storage)?;
    let records = selected(tx, agent, run, Some(files), 0, count).await?;
    let ids = records.iter().map(|row| row.id).collect::<std::collections::BTreeSet<_>>();
    (ids.len() == files.len()).then_some(()).ok_or(InferenceError::Forbidden)
}

pub(crate) async fn list(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    // The directory requests one extra row to establish its next cursor.
    if offset < 0 || limit < 1 {
        return Err(InferenceError::InvalidRequest(
            "Invalid Process attachment page.",
        ));
    }
    Ok(selected(tx, agent, run, None, offset, limit)
        .await?
        .into_iter()
        .map(Attachment::metadata)
        .collect())
}

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    file: Uuid,
    content: bool,
) -> Result<(Value, Option<Vec<u8>>), InferenceError> {
    let item = selected(tx, agent, run, Some(&[file]), 0, 1)
        .await?
        .pop()
        .ok_or(InferenceError::Forbidden)?;
    let bytes = if content {
        // The link and file remain share-locked during the verified disk read.
        let root = storage::configured_file_root().ok_or(InferenceError::Storage)?;
        Some(
            storage::read_immutable_file(tx, &root, file)
                .await
                .map_err(|error| match error {
                    storage::DiskError::Database(_) => InferenceError::Storage,
                    _ => InferenceError::Forbidden,
                })?,
        )
    } else {
        None
    };
    Ok((item.metadata(), bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::file_share::process_directory,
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
    ) -> Result<Value, InferenceError> {
        process_directory::read(tx, agent, name, args.as_object().unwrap().clone()).await
    }

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL and a disposable file store"]
    async fn postgres_process_directory_attachments_page_verify_bytes_and_recheck_grants()
    -> Result<(), Box<dyn std::error::Error>> {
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
            Err(InferenceError::Forbidden)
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
                Err(InferenceError::Forbidden)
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
            Err(InferenceError::Forbidden)
        );
        assert_eq!(list(&mut tx, owner, run, 0, 50).await?.len(), 1);
        tx.rollback().await?;
        Ok(())
    }
}
