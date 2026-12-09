//! Portable release identity, selection and receipts in the existing registry.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use super::{
    archive::{InvalidArchive, VerifiedArchive},
    catalogue::VerifiedIndex,
    manifest,
    provider::{self, ProviderPolicy, RELEASE_FIELDS, StoredMetadata},
};

#[derive(Debug)]
pub(super) enum Error {
    Archive(InvalidArchive),
    Conflict(&'static str),
    NotFound,
    Forbidden,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(Serialize)]
pub(super) struct Preview {
    manifest: Value,
    pub digest: String,
    signer: String,
    compatibility: &'static str,
    host_version: String,
    pub host_identity: String,
    can_force: bool,
}

impl Preview {
    pub(super) async fn inspect(
        bundle: &VerifiedArchive,
        policy: &ProviderPolicy,
    ) -> Result<Self, Error> {
        let compatibility = if policy
            .watermark()
            .await?
            .as_ref()
            .is_some_and(|index| index.is_revoked(&bundle.digest))
        {
            "revoked"
        } else {
            offered(&bundle.manifest, policy)
        };
        Ok(Self {
            manifest: serde_json::to_value(&bundle.manifest)
                .map_err(|_| Error::Conflict("invalid_bundle"))?,
            digest: bundle.digest.clone(),
            signer: bundle.signer.clone(),
            compatibility,
            host_version: policy.host_version.clone(),
            host_identity: policy.host_identity.clone(),
            can_force: policy.is_dev && compatibility == "host_version",
        })
    }
}

fn offered(manifest: &manifest::Manifest, policy: &ProviderPolicy) -> &'static str {
    if !manifest.native_providers() {
        "legacy_executable"
    } else if !policy.allowed(&manifest.code) {
        "native_publisher_required"
    } else if !manifest.host_supported(&policy.host_version) {
        "host_version"
    } else {
        "supported"
    }
}

#[derive(Serialize)]
pub(super) struct Release {
    #[serde(flatten)]
    preview: Preview,
    installed: bool,
    selected: bool,
    pub active: bool,
    forced: bool,
}

async fn present(
    db: &mut PgConnection,
    row: &StoredMetadata,
    policy: &ProviderPolicy,
    watermark: Option<&VerifiedIndex>,
) -> Result<Release, Error> {
    let manifest: Value =
        serde_json::from_str(&row.manifest).map_err(|_| Error::Conflict("invalid_bundle"))?;
    let revoked = row.revoked || watermark.is_some_and(|index| index.is_revoked(&row.digest));
    let mut compatibility = "unsupported_runtime";
    if revoked {
        compatibility = "revoked";
    } else if let Some(parsed) = row.manifest() {
        let trusted = parsed
            .code
            .split_once('.')
            .and_then(|(publisher, _)| policy.publishers.get(publisher));
        if trusted
            .and_then(|key| hex::decode(key).ok())
            .filter(|key| key.len() == 32)
            .is_none_or(|key| {
                use sha2::{Digest, Sha256};
                hex::encode(Sha256::digest(key)) != row.signer
            })
        {
            compatibility = "untrusted_publisher";
        } else if parsed.provider_members().is_some() {
            compatibility = offered(&parsed, policy);
        }
    }
    let forced = policy.forced(row.forced_host.as_deref());
    let active = row.active
        && row.installed
        && (compatibility == "supported" || compatibility == "host_version" && forced)
        && row.verify(db, policy, true).await?.is_some();
    Ok(Release {
        preview: Preview {
            manifest,
            digest: row.digest.clone(),
            signer: row.signer.clone(),
            compatibility,
            host_version: policy.host_version.clone(),
            host_identity: policy.host_identity.clone(),
            can_force: policy.is_dev && compatibility == "host_version",
        },
        installed: row.installed,
        selected: row.active && !revoked,
        active,
        forced,
    })
}

pub(super) async fn install(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    user: i32,
    archive: &[u8],
    bundle: &VerifiedArchive,
    digest: &str,
    host: &str,
    force: bool,
) -> Result<Release, Error> {
    if digest != bundle.digest || host != policy.host_identity {
        return Err(Error::Conflict("preview_changed"));
    }
    if force && !policy.is_dev {
        return Err(Error::Forbidden);
    }
    let compatibility = offered(&bundle.manifest, policy);
    let forced = compatibility == "host_version" && force;
    if compatibility != "supported" && !forced {
        return Err(Error::Conflict(compatibility));
    }
    let watermark = policy.watermark().await?;
    let code = &bundle.manifest.code;
    let version = &bundle.manifest.version;
    let previous = get(db, code, version).await?;
    if previous.as_ref().is_some_and(|row| row.revoked)
        || watermark
            .as_ref()
            .is_some_and(|index| index.is_revoked(digest))
    {
        return Err(Error::Conflict("revoked"));
    }
    let publisher_conflict = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.plugin_releases WHERE code=$1 AND signer<>$2)",
    )
    .bind(code)
    .bind(&bundle.signer)
    .fetch_one(&mut *db)
    .await?;
    if publisher_conflict {
        return Err(Error::Conflict("publisher_conflict"));
    }
    let forced_host = forced.then_some(policy.host_identity.as_str());
    if let Some(row) = previous.as_ref() {
        if row.digest != digest {
            return Err(Error::Conflict("version_conflict"));
        }
        if row.installed && row.forced_host.as_deref() == forced_host {
            return present(db, row, policy, watermark.as_ref()).await;
        }
        sqlx::query("UPDATE public.plugin_releases SET installed=true, archive=$2, forced_host=$3, active=false WHERE id=$1")
            .bind(row.id).bind(archive).bind(forced_host).execute(&mut *db).await?;
        event(db, row.id, user, "installed", forced, policy).await?;
    } else {
        let manifest = serde_json::to_string(&bundle.manifest)
            .map_err(|_| Error::Conflict("invalid_bundle"))?;
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO public.plugin_releases
                (code,version,signer,digest,manifest,presets,archive,installed,active,forced_host)
             VALUES($1,$2,$3,$4,$5,'[]',$6,true,false,$7) RETURNING id",
        )
        .bind(code)
        .bind(version)
        .bind(&bundle.signer)
        .bind(digest)
        .bind(manifest)
        .bind(archive)
        .bind(forced_host)
        .fetch_one(&mut *db)
        .await?;
        event(db, id, user, "installed", forced, policy).await?;
    }
    let updated = get(db, code, version).await?.ok_or(Error::NotFound)?;
    present(db, &updated, policy, watermark.as_ref()).await
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Activate,
    Deactivate,
    Remove,
}

pub(super) async fn change(
    db: &mut PgConnection,
    policy: &ProviderPolicy,
    user: i32,
    code: &str,
    version: &str,
    action: Action,
    host: &str,
) -> Result<Release, Error> {
    if host != policy.host_identity {
        return Err(Error::Conflict("preview_changed"));
    }
    let row = get(db, code, version).await?.ok_or(Error::NotFound)?;
    if !row
        .manifest()
        .is_some_and(|manifest| manifest.native_providers())
    {
        return Err(Error::Conflict("unsupported_runtime"));
    }
    let watermark = policy.watermark().await?;
    match action {
        Action::Activate => {
            if !row.installed {
                return Err(Error::Conflict("not_installed"));
            }
            if row.revoked
                || watermark
                    .as_ref()
                    .is_some_and(|index| index.is_revoked(&row.digest))
            {
                return Err(Error::Conflict("revoked"));
            }
            let bundle = row
                .verify(db, policy, false)
                .await?
                .ok_or(Error::Conflict("invalid_bundle"))?;
            let compatibility = offered(&bundle.manifest, policy);
            let forced =
                compatibility == "host_version" && policy.forced(row.forced_host.as_deref());
            if compatibility != "supported" && !forced {
                return Err(Error::Conflict(compatibility));
            }
            let existing = provider::effective(db, policy, None, Some(code)).await?;
            if bundle
                .providers
                .iter()
                .any(|candidate| existing.iter().any(|item| item.code == candidate.code))
            {
                return Err(Error::Conflict("activation_error"));
            }
            if row.active && row.verify(db, policy, true).await?.is_some() {
                return present(db, &row, policy, watermark.as_ref()).await;
            }
            let previous: Option<i32> = sqlx::query_scalar(
                "UPDATE public.plugin_releases SET active=false WHERE code=$1 AND active AND id<>$2 RETURNING id",
            ).bind(code).bind(row.id).fetch_optional(&mut *db).await?;
            if let Some(id) = previous {
                event(db, id, user, "deactivated", false, policy).await?;
            }
            sqlx::query("UPDATE public.plugin_releases SET active=true WHERE id=$1")
                .bind(row.id)
                .execute(&mut *db)
                .await?;
            event(db, row.id, user, "activated", forced, policy).await?;
        }
        Action::Deactivate if row.active => {
            sqlx::query("UPDATE public.plugin_releases SET active=false WHERE id=$1")
                .bind(row.id)
                .execute(&mut *db)
                .await?;
            event(db, row.id, user, "deactivated", false, policy).await?;
        }
        Action::Remove if row.active => return Err(Error::Conflict("deactivate_first")),
        Action::Remove if row.installed => {
            sqlx::query("UPDATE public.plugin_releases SET installed=false, archive=NULL, forced_host=NULL, presets='[]' WHERE id=$1")
                .bind(row.id).execute(&mut *db).await?;
            event(db, row.id, user, "removed", false, policy).await?;
        }
        _ => {}
    }
    let updated = get(db, code, version).await?.ok_or(Error::NotFound)?;
    present(db, &updated, policy, watermark.as_ref()).await
}

pub(super) async fn lock(db: &mut PgConnection) -> Result<(), Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('plugin-releases',0))")
        .execute(db)
        .await?;
    Ok(())
}

async fn get(
    db: &mut PgConnection,
    code: &str,
    version: &str,
) -> Result<Option<StoredMetadata>, Error> {
    Ok(sqlx::query_as(&format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases WHERE code=$1 AND version=$2"
    ))
    .bind(code)
    .bind(version)
    .fetch_optional(db)
    .await?)
}

async fn event(
    db: &mut PgConnection,
    id: i32,
    user: i32,
    name: &str,
    forced: bool,
    policy: &ProviderPolicy,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO public.plugin_events (release_id,user_id,operation,forced,host_version,host_revision,host_identity)
                VALUES ($1,$2,$3,$4,$5,$6,$7)")
        .bind(id).bind(user).bind(name).bind(forced)
        .bind(forced.then_some(&policy.host_version))
        .bind(forced.then_some(&policy.revision))
        .bind(forced.then_some(&policy.host_identity))
        .execute(db).await?;
    Ok(())
}

pub(super) async fn inventory(
    pool: &PgPool,
    policy: &ProviderPolicy,
) -> Result<Vec<Release>, Error> {
    let mut db = pool.acquire().await?;
    let rows: Vec<StoredMetadata> = sqlx::query_as(&format!(
        "SELECT DISTINCT ON (code) {RELEASE_FIELDS} FROM public.plugin_releases
         ORDER BY code, active DESC, installed DESC, string_to_array(version,'.')::integer[] DESC",
    ))
    .fetch_all(&mut *db)
    .await?;
    let watermark = policy.watermark().await?;
    let mut releases = Vec::new();
    for row in rows {
        releases.push(present(&mut db, &row, policy, watermark.as_ref()).await?);
    }
    Ok(releases)
}

#[derive(Serialize, sqlx::FromRow)]
struct Event {
    version: String,
    operation: String,
    occurred_at: chrono::DateTime<chrono::Utc>,
    forced: bool,
}

#[derive(Serialize)]
pub(super) struct Detail {
    code: String,
    releases: Vec<Release>,
    events: Vec<Event>,
}

pub(super) async fn detail(
    pool: &PgPool,
    policy: &ProviderPolicy,
    code: String,
) -> Result<Detail, Error> {
    let mut db = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *db)
        .await?;
    let rows: Vec<StoredMetadata> = sqlx::query_as(&format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases
         WHERE code=$1 ORDER BY string_to_array(version,'.')::integer[] DESC",
    ))
    .bind(&code)
    .fetch_all(&mut *db)
    .await?;
    if rows.is_empty() {
        return Err(Error::NotFound);
    }
    let watermark = policy.watermark().await?;
    let mut releases = Vec::new();
    for row in rows {
        releases.push(present(&mut db, &row, policy, watermark.as_ref()).await?);
    }
    let events = sqlx::query_as(
        "SELECT version, operation, occurred_at, forced FROM public.plugin_events
         JOIN public.plugin_releases ON release_id=plugin_releases.id
         WHERE code=$1 ORDER BY plugin_events.id DESC LIMIT 50",
    )
    .bind(&code)
    .fetch_all(&mut *db)
    .await?;
    db.commit().await?;
    Ok(Detail {
        code,
        releases,
        events,
    })
}
