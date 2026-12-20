//! Register immutable bytes and their logical references in the caller's
//! transaction. Domains retain responsibility for admission and publication.
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

#[cfg(target_os = "linux")]
use super::{StagedFile, file_key};

/// File identities have no ambient read rights. Callers must first
/// authorize the source through its owning domain.
#[derive(sqlx::FromRow)]
pub(crate) struct Manifest {
    pub name: String,
    pub media_type: String,
    pub size_bytes: i64,
    pub sha256: String,
}

pub(crate) enum FileLock {
    Share,
    NoKeyUpdate,
    Update,
}

/// The caller supplies distinct IDs. Acquire all live rows in UUID order,
/// then read the current rights in a new statement after any lock wait.
pub(crate) async fn lock_files(
    db: &mut PgConnection,
    ids: &[Uuid],
    mode: FileLock,
) -> Result<bool, sqlx::Error> {
    if ids.is_empty() {
        return Ok(true);
    }
    macro_rules! locked_count {
        ($mode:literal) => {
            concat!(
                "SELECT count(*) FROM (SELECT id FROM public.files WHERE id=ANY($1)
                   AND backend='disk' AND deleted_at IS NULL AND purged_at IS NULL
                   ORDER BY id FOR ",
                $mode,
                ") AS locked"
            )
        };
    }
    let sql = match mode {
        FileLock::Share => locked_count!("SHARE"),
        FileLock::NoKeyUpdate => locked_count!("NO KEY UPDATE"),
        FileLock::Update => locked_count!("UPDATE"),
    };
    let count: i64 = sqlx::query_scalar(sql).bind(ids).fetch_one(db).await?;
    Ok(count == ids.len() as i64)
}

pub(crate) async fn lock_manifest(
    db: &mut PgConnection,
    file: Uuid,
) -> Result<Option<Manifest>, sqlx::Error> {
    sqlx::query_as(
        "SELECT name,media_type,size_bytes,sha256 FROM public.files
         WHERE id=$1 AND backend='disk' AND deleted_at IS NULL AND purged_at IS NULL FOR SHARE",
    )
    .bind(file)
    .fetch_optional(db)
    .await
}

pub(crate) async fn lock_image(
    db: &mut PgConnection,
    file: Uuid,
    max_bytes: i64,
) -> Result<bool, sqlx::Error> {
    Ok(lock_manifest(db, file).await?.is_some_and(|row| {
        let media = row
            .media_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim_matches(' ');
        (1..=max_bytes).contains(&row.size_bytes)
            && (media.eq_ignore_ascii_case("image/png") || media.eq_ignore_ascii_case("image/jpeg"))
    }))
}

pub(crate) async fn alias_prefixes(
    db: &mut PgConnection,
    prefixes: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT prefix FROM unnest($1::text[]) WITH ORDINALITY AS r(prefix,position)
         WHERE EXISTS(SELECT FROM public.file_aliases a WHERE starts_with(a.uri,r.prefix))
         ORDER BY position",
    )
    .bind(prefixes)
    .fetch_all(db)
    .await
}

#[cfg(target_os = "linux")]
pub(crate) struct FileRegistration<'a> {
    pub id: Uuid,
    pub name: &'a str,
    pub media_type: &'a str,
    pub size_bytes: u64,
    pub sha256: &'a str,
    pub created_by: Option<i32>,
}

#[cfg(target_os = "linux")]
impl FileRegistration<'_> {
    /// Only for a fresh identity. A conflicting UUID or alias aborts the
    /// statement, including the manifest. Never adopt another domain's file.
    pub(crate) async fn register(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        alias: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        Self::register_chunk(tx, &[(self, alias)]).await
    }

    pub(crate) async fn register_many(
        tx: &mut Transaction<'_, Postgres>,
        files: &[(Self, String)],
    ) -> Result<(), sqlx::Error> {
        for chunk in files.chunks(500) {
            let entries: Vec<_> = chunk
                .iter()
                .map(|(f, uri)| (f, Some(uri.as_str())))
                .collect();
            Self::register_chunk(tx, &entries).await?;
        }
        Ok(())
    }

    /// One bounded batch of fresh identities. A source may defer its alias
    /// until domain publication in this same transaction.
    pub(crate) async fn register_chunk(
        tx: &mut Transaction<'_, Postgres>,
        entries: &[(&Self, Option<&str>)],
    ) -> Result<(), sqlx::Error> {
        if entries.is_empty() {
            return Ok(());
        }
        let sizes: Vec<_> = entries
            .iter()
            .map(|(f, _)| i64::try_from(f.size_bytes))
            .collect::<Result<_, _>>()
            .map_err(|_| sqlx::Error::Protocol("File size exceeds the registry limit".into()))?;
        sqlx::query(
            "WITH incoming(id,name,media_type,size_bytes,sha256,storage_key,created_by,uri) AS (
                SELECT * FROM unnest($1::uuid[],$2::text[],$3::text[],$4::bigint[],
                                     $5::text[],$6::text[],$7::integer[],$8::text[])
             ), stored AS (
                INSERT INTO public.files
                    (id,name,original_name,media_type,size_bytes,sha256,backend,storage_key,created_by)
                SELECT id,name,name,media_type,size_bytes,sha256,'disk',storage_key,created_by
                FROM incoming RETURNING id
             )
             INSERT INTO public.file_aliases(id,file_id,uri)
             SELECT gen_random_uuid(),id,uri FROM stored JOIN incoming USING(id)
             WHERE uri IS NOT NULL",
        )
        .bind(entries.iter().map(|(f, _)| f.id).collect::<Vec<_>>())
        .bind(entries.iter().map(|(f, _)| f.name).collect::<Vec<_>>())
        .bind(entries.iter().map(|(f, _)| f.media_type).collect::<Vec<_>>())
        .bind(sizes)
        .bind(entries.iter().map(|(f, _)| f.sha256).collect::<Vec<_>>())
        .bind(entries.iter().map(|(f, _)| file_key(f.id)).collect::<Vec<_>>())
        .bind(entries.iter().map(|(f, _)| f.created_by).collect::<Vec<_>>())
        .bind(entries.iter().map(|(_, uri)| *uri).collect::<Vec<_>>())
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl StagedFile {
    pub(crate) async fn register(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
        name: &str,
        media_type: &str,
        created_by: Option<i32>,
        alias: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        FileRegistration {
            id,
            name,
            media_type,
            size_bytes: self.size(),
            sha256: &self.sha256(),
            created_by,
        }
        .register(tx, alias)
        .await
    }
}

/// Call only after the domain has authorized the exact reference and locked
/// the manifest. An unchanged name preserves the last editor and timestamp.
pub(crate) async fn rename_file(
    db: &mut PgConnection,
    file: Uuid,
    name: &str,
    user: impl Into<Option<i32>>,
) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        "UPDATE public.files SET name=$2,
            updated_at=CASE WHEN $3::int IS NULL THEN updated_at ELSE clock_timestamp() END,
            updated_by=coalesce($3,updated_by)
         WHERE id=$1 AND deleted_at IS NULL AND name IS DISTINCT FROM $2",
    )
    .bind(file)
    .bind(name)
    .bind(user.into())
    .execute(db)
    .await?;
    Ok(updated.rows_affected() != 0)
}

/// A retirement must take the volume and manifest locks before an alias lock.
pub(crate) async fn has_alias(db: &mut PgConnection, uri: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.file_aliases WHERE uri=$1)")
        .bind(uri)
        .fetch_one(db)
        .await
}

pub(crate) async fn lock_alias(
    db: &mut PgConnection,
    uri: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT file_id FROM public.file_aliases WHERE uri=$1 FOR SHARE")
        .bind(uri)
        .fetch_optional(db)
        .await
}

/// The caller checks file access and holds its manifest lock. A stale
/// fingerprint or oversized derivative is a miss, never a partial payload.
#[cfg(target_os = "linux")]
pub(crate) async fn derivative(
    db: &mut PgConnection,
    file: Uuid,
    namespace: &str,
    fingerprint: &str,
    limit: i32,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT payload FROM public.file_derivatives WHERE file_id=$1 AND namespace=$2
         AND fingerprint=$3 AND octet_length(payload::text)<$4",
    )
    .bind(file)
    .bind(namespace)
    .bind(fingerprint)
    .bind(limit)
    .fetch_optional(db)
    .await
}

/// The caller has already authorized and locked the file. The optional
/// namespace checks a prepared derivative without transferring its payload.
#[cfg(target_os = "linux")]
pub(crate) async fn derivative_status(
    db: &mut PgConnection,
    file: Uuid,
    namespace: Option<&str>,
) -> Result<(String, String, i64, bool), sqlx::Error> {
    sqlx::query_as(
        "SELECT f.sha256,f.media_type,f.size_bytes,
                $2::text IS NOT NULL AND EXISTS(
                    SELECT FROM public.file_derivatives d WHERE d.file_id=f.id
                    AND d.fingerprint=f.sha256 AND d.namespace=$2)
         FROM public.files f WHERE f.id=$1 AND f.deleted_at IS NULL AND f.purged_at IS NULL",
    )
    .bind(file)
    .bind(namespace)
    .fetch_one(db)
    .await
}

#[cfg(target_os = "linux")]
pub(crate) enum DerivativeWrite {
    NewFingerprint,
    ChangedPayload,
}

#[cfg(target_os = "linux")]
pub(crate) async fn store_derivative(
    db: &mut PgConnection,
    file: Uuid,
    namespace: &str,
    fingerprint: &str,
    payload: &serde_json::Value,
    mode: DerivativeWrite,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO public.file_derivatives AS d (id,file_id,namespace,fingerprint,payload)
         VALUES(gen_random_uuid(),$1,$2,$3,$4) ON CONFLICT(file_id,namespace)
         DO UPDATE SET fingerprint=excluded.fingerprint,payload=excluded.payload
         WHERE d.fingerprint IS DISTINCT FROM excluded.fingerprint
            OR ($5 AND d.payload IS DISTINCT FROM excluded.payload)
         RETURNING id",
    )
    .bind(file)
    .bind(namespace)
    .bind(fingerprint)
    .bind(payload)
    .bind(matches!(mode, DerivativeWrite::ChangedPayload))
    .fetch_optional(db)
    .await
}

pub(crate) async fn add_alias(
    tx: &mut Transaction<'_, Postgres>,
    file: Uuid,
    uri: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO public.file_aliases(id,file_id,uri) VALUES(gen_random_uuid(),$1,$2)")
        .bind(file)
        .bind(uri)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn add_aliases(
    tx: &mut Transaction<'_, Postgres>,
    files: &[Uuid],
    uris: &[String],
) -> Result<(), sqlx::Error> {
    if files.len() != uris.len() {
        return Err(sqlx::Error::Protocol(
            "Mismatched file and alias counts".into(),
        ));
    }
    if !files.is_empty() {
        sqlx::query(
            "INSERT INTO public.file_aliases(id,file_id,uri)
             SELECT gen_random_uuid(),file_id,uri FROM unnest($1::uuid[],$2::text[]) AS refs(file_id,uri)",
        )
        .bind(files)
        .bind(uris)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}
