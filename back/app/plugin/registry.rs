//! Portable release identity, selection and receipts in the existing registry.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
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
    pub(super) fn catalogue(
        release: super::catalogue::CatalogueRelease,
        policy: &ProviderPolicy,
        coexist: bool,
    ) -> Result<Self, Error> {
        let compatibility = if !trusted(&release.manifest, &release.signer, policy) {
            "untrusted_publisher"
        } else if coexist {
            super::preview::compatibility(&release.manifest, policy, !release.unsupported_presets)
        } else if release.unsupported_presets {
            "unsupported_service"
        } else {
            offered(&release.manifest, policy)
        };
        Self::new(
            &release.manifest,
            release.digest,
            release.signer,
            compatibility,
            policy,
        )
    }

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
        } else if !bundle.presets_supported {
            "unsupported_service"
        } else {
            offered(&bundle.manifest, policy)
        };
        Self::new(
            &bundle.manifest,
            bundle.digest.clone(),
            bundle.signer.clone(),
            compatibility,
            policy,
        )
    }

    pub(super) fn new(
        manifest: &manifest::Manifest,
        digest: String,
        signer: String,
        compatibility: &'static str,
        policy: &ProviderPolicy,
    ) -> Result<Self, Error> {
        Ok(Self {
            manifest: serde_json::to_value(manifest)
                .map_err(|_| Error::Conflict("invalid_bundle"))?,
            digest,
            signer,
            compatibility,
            host_version: policy.host_version.clone(),
            host_identity: policy.host_identity.clone(),
            can_force: policy.is_dev && compatibility == "host_version",
        })
    }
}

fn trusted(manifest: &manifest::Manifest, signer: &str, policy: &ProviderPolicy) -> bool {
    manifest
        .code
        .split_once('.')
        .and_then(|(publisher, _)| policy.publishers.get(publisher))
        .and_then(|key| hex::decode(key).ok())
        .is_some_and(|key| key.len() == 32 && hex::encode(Sha256::digest(key)) == signer)
}

fn offered(manifest: &manifest::Manifest, policy: &ProviderPolicy) -> &'static str {
    if !manifest.native_providers() && !manifest.declarative() {
        "legacy_executable"
    } else if !manifest.declarative() && !policy.allowed(&manifest.code) {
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

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum InventoryEntry {
    Signed(Release),
    Sample(Value),
}

/// Selection in PostgreSQL is necessary but does not prove that the API
/// process successfully published a Python contribution after restart.
pub(super) fn live_policy(policy: ProviderPolicy) -> ProviderPolicy {
    let mut policy = super::preview::python_policy(policy);
    policy.python_digests =
        super::preview::live_snapshot(&policy.catalogue_directory, ".python-active.json")
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .map(std::sync::Arc::new);
    policy
}

pub(super) fn published(policy: &ProviderPolicy, digest: &str) -> bool {
    policy
        .python_digests
        .as_ref()
        .is_some_and(|active| active.contains(digest))
}

async fn present(
    db: &mut PgConnection,
    row: &StoredMetadata,
    policy: &ProviderPolicy,
    watermark: Option<&VerifiedIndex>,
    coexist: bool,
) -> Result<Release, Error> {
    present_all(db, std::slice::from_ref(row), policy, watermark, coexist)
        .await?
        .pop()
        .ok_or(Error::NotFound)
}

async fn present_all(
    db: &mut PgConnection,
    rows: &[StoredMetadata],
    policy: &ProviderPolicy,
    watermark: Option<&VerifiedIndex>,
    coexist: bool,
) -> Result<Vec<Release>, Error> {
    let mut releases = Vec::with_capacity(rows.len());
    let mut candidates = std::collections::BTreeMap::new();
    for row in rows {
        let (release, eligible) = describe(row, policy, watermark, coexist)?;
        if eligible {
            candidates.insert(row.id, releases.len());
        }
        releases.push(release);
    }
    let selected: Vec<_> = rows.iter().filter(|row| candidates.contains_key(&row.id)).collect();
    StoredMetadata::verify_selected(db, policy, true, &selected, |id, bundle| {
        releases[candidates[&id]].active = bundle.presets_supported;
    })
    .await?;
    Ok(releases)
}

fn describe(
    row: &StoredMetadata,
    policy: &ProviderPolicy,
    watermark: Option<&VerifiedIndex>,
    coexist: bool,
) -> Result<(Release, bool), Error> {
    let manifest: Value =
        serde_json::from_str(&row.manifest).map_err(|_| Error::Conflict("invalid_bundle"))?;
    let revoked = row.revoked || watermark.is_some_and(|index| index.is_revoked(&row.digest));
    let mut compatibility = "unsupported_runtime";
    let mut effective = true;
    if revoked {
        compatibility = "revoked";
    } else if let Some(parsed) = row.manifest() {
        if !trusted(&parsed, &row.signer, policy) {
            compatibility = "untrusted_publisher";
        } else if coexist {
            compatibility = super::preview::compatibility(&parsed, policy, true);
            effective = parsed.declarative() || published(policy, &row.digest);
        } else if parsed.provider_members().is_some() || parsed.declarative() {
            compatibility = offered(&parsed, policy);
        }
    }
    let forced = policy.forced(row.forced_host.as_deref());
    let eligible = row.active
        && effective
        && row.installed
        && (compatibility == "supported" || compatibility == "host_version" && forced);
    let release = Release {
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
        active: false,
        forced,
    };
    Ok((release, eligible))
}

pub(super) async fn install(
    db: &mut PgConnection,
    facts: &mut Vec<crate::core::events::Fact>,
    policy: &ProviderPolicy,
    user: i32,
    archive: &[u8],
    bundle: &VerifiedArchive,
    digest: &str,
    host: &str,
    force: bool,
    coexist: bool,
) -> Result<Release, Error> {
    if coexist && !bundle.manifest.python_format() {
        return Err(Error::Archive(InvalidArchive::Invalid));
    }
    if digest != bundle.digest || (!coexist && host != policy.host_identity) {
        return Err(Error::Conflict("preview_changed"));
    }
    if force && !policy.is_dev {
        return Err(Error::Forbidden);
    }
    if !coexist && !bundle.presets_supported {
        return Err(Error::Conflict("unsupported_service"));
    }
    let presets =
        serde_json::to_string(&bundle.presets).map_err(|_| Error::Conflict("invalid_bundle"))?;
    let compatibility = if coexist {
        super::preview::compatibility(&bundle.manifest, policy, bundle.presets_supported)
    } else {
        offered(&bundle.manifest, policy)
    };
    let forced = compatibility == "host_version" && force && host == policy.host_identity;
    if compatibility != "supported" && !forced {
        return Err(Error::Conflict(compatibility));
    }
    let watermark = policy.watermark().await?;
    let code = &bundle.manifest.code;
    let version = &bundle.manifest.version;
    if coexist
        && policy.is_dev
        && super::samples::get(policy, code)
            .await
            .is_some_and(|sample| sample["target"] == "documents")
    {
        return Err(Error::Conflict("development_sample"));
    }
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
            return present(db, row, policy, watermark.as_ref(), coexist).await;
        }
        sqlx::query("UPDATE public.plugin_releases SET installed=true, archive=$2, forced_host=$3, active=false, presets=$4 WHERE id=$1")
            .bind(row.id).bind(archive).bind(forced_host).bind(&presets).execute(&mut *db).await?;
        event(db, row.id, user, "installed", forced, policy).await?;
    } else {
        let manifest = serde_json::to_string(&bundle.manifest)
            .map_err(|_| Error::Conflict("invalid_bundle"))?;
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO public.plugin_releases
                (code,version,signer,digest,manifest,presets,archive,installed,active,forced_host)
             VALUES($1,$2,$3,$4,$5,$8,$6,true,false,$7) RETURNING id",
        )
        .bind(code)
        .bind(version)
        .bind(&bundle.signer)
        .bind(digest)
        .bind(manifest)
        .bind(archive)
        .bind(forced_host)
        .bind(&presets)
        .fetch_one(&mut *db)
        .await?;
        event(db, id, user, "installed", forced, policy).await?;
    }
    facts.push(crate::core::events::Fact::PluginInstalled);
    let updated = get(db, code, version).await?.ok_or(Error::NotFound)?;
    present(db, &updated, policy, watermark.as_ref(), coexist).await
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
    facts: &mut Vec<crate::core::events::Fact>,
    policy: &ProviderPolicy,
    user: i32,
    code: &str,
    version: &str,
    action: Action,
    host: Option<&str>,
    coexist: bool,
) -> Result<InventoryEntry, Error> {
    let Some(host) = host else {
        if !coexist || !policy.is_dev {
            return Err(Error::NotFound);
        }
        let sample = super::operations::sample(db, policy, code, version, action).await?;
        return Ok(InventoryEntry::Sample(sample));
    };
    if !coexist && host != policy.host_identity {
        return Err(Error::Conflict("preview_changed"));
    }
    let Some(row) = get(db, code, version).await? else {
        if coexist && policy.is_dev && super::samples::get(policy, code).await.is_some() {
            return Err(Error::Conflict("development_sample"));
        }
        return Err(Error::NotFound);
    };
    let manifest = row
        .manifest()
        .ok_or(Error::Conflict("unsupported_runtime"))?;
    let executable = !manifest.declarative() && manifest.python_format();
    if !coexist && !manifest.native_providers() && !manifest.declarative() {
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
            if coexist && !trusted(&manifest, &row.signer, policy) {
                return Err(Error::Conflict("untrusted_publisher"));
            }
            let bundle = row
                .verify(db, policy, false)
                .await?
                .ok_or(Error::Conflict("invalid_bundle"))?;
            let compatibility = if coexist {
                super::preview::compatibility(&bundle.manifest, policy, bundle.presets_supported)
            } else {
                offered(&bundle.manifest, policy)
            };
            if !coexist && !bundle.presets_supported {
                return Err(Error::Conflict("unsupported_service"));
            }
            let forced = compatibility == "host_version"
                && policy.forced(row.forced_host.as_deref())
                && host == policy.host_identity;
            if compatibility != "supported" && !forced {
                return Err(Error::Conflict(compatibility));
            }
            if coexist && (executable || replaces_executable(db, code, row.id).await?) {
                super::presets::check_conflicts(db, policy, code, &bundle.presets).await?;
                return Err(Error::Conflict("unsupported_runtime"));
            }
            if !bundle.providers.is_empty() {
                let existing = provider::effective(db, policy, None, Some(code)).await?;
                if bundle
                    .providers
                    .iter()
                    .any(|candidate| existing.iter().any(|item| item.code == candidate.code))
                {
                    return Err(Error::Conflict("activation_error"));
                }
            }
            if row.active && row.verify(db, policy, true).await?.is_some() {
                let release = present(db, &row, policy, watermark.as_ref(), coexist).await?;
                return Ok(InventoryEntry::Signed(release));
            }
            super::presets::check_conflicts(db, policy, code, &bundle.presets).await?;
            let previous: Option<i32> = sqlx::query_scalar(
                "UPDATE public.plugin_releases SET active=false WHERE code=$1 AND active AND id<>$2 RETURNING id",
            ).bind(code).bind(row.id).fetch_optional(&mut *db).await?;
            if let Some(id) = previous {
                event(db, id, user, "deactivated", false, policy).await?;
                facts.push(crate::core::events::Fact::PluginDeactivated);
            }
            sqlx::query("UPDATE public.plugin_releases SET active=true WHERE id=$1")
                .bind(row.id)
                .execute(&mut *db)
                .await?;
            event(db, row.id, user, "activated", forced, policy).await?;
            facts.push(crate::core::events::Fact::PluginActivated);
        }
        Action::Deactivate if row.active => {
            if coexist && executable {
                return Err(Error::Conflict("unsupported_runtime"));
            }
            sqlx::query("UPDATE public.plugin_releases SET active=false WHERE id=$1")
                .bind(row.id)
                .execute(&mut *db)
                .await?;
            event(db, row.id, user, "deactivated", false, policy).await?;
            facts.push(crate::core::events::Fact::PluginDeactivated);
        }
        Action::Remove if row.active => return Err(Error::Conflict("deactivate_first")),
        Action::Remove if row.installed => {
            sqlx::query("UPDATE public.plugin_releases SET installed=false, archive=NULL, forced_host=NULL, presets='[]' WHERE id=$1")
                .bind(row.id).execute(&mut *db).await?;
            event(db, row.id, user, "removed", false, policy).await?;
            facts.push(crate::core::events::Fact::PluginRemoved);
        }
        _ => {}
    }
    let updated = get(db, code, version).await?.ok_or(Error::NotFound)?;
    let release = present(db, &updated, policy, watermark.as_ref(), coexist).await?;
    Ok(InventoryEntry::Signed(release))
}

// Switching back to a declarative version also withdraws the old runtime
// generation. Refuse the switch without a compatible runtime.
async fn replaces_executable(
    db: &mut PgConnection,
    code: &str,
    candidate: i32,
) -> Result<bool, Error> {
    let previous: Option<StoredMetadata> = sqlx::query_as(&format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases
         WHERE code=$1 AND active AND id<>$2"
    ))
    .bind(code)
    .bind(candidate)
    .fetch_optional(db)
    .await?;
    Ok(previous
        .and_then(|row| row.manifest())
        .is_some_and(|manifest| manifest.python_format() && !manifest.declarative()))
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
    coexist: bool,
) -> Result<Vec<InventoryEntry>, Error> {
    let mut db = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let rows: Vec<StoredMetadata> = sqlx::query_as(&format!(
        "SELECT DISTINCT ON (code) {RELEASE_FIELDS} FROM public.plugin_releases
         ORDER BY code, active DESC, installed DESC, string_to_array(version,'.')::integer[] DESC",
    ))
    .fetch_all(&mut *db)
    .await?;
    let watermark = policy.watermark().await?;
    let mut releases = super::samples::inventory(&mut db, policy)
        .await?
        .into_iter()
        .map(|(code, sample)| (code, InventoryEntry::Sample(sample)))
        .collect::<std::collections::BTreeMap<_, _>>();
    let signed = present_all(&mut db, &rows, policy, watermark.as_ref(), coexist).await?;
    for (row, release) in rows.into_iter().zip(signed) {
        releases.insert(row.code, InventoryEntry::Signed(release));
    }
    db.commit().await?;
    Ok(releases.into_values().collect())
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
    releases: Vec<InventoryEntry>,
    events: Vec<Event>,
}

pub(super) async fn detail(
    pool: &PgPool,
    policy: &ProviderPolicy,
    code: String,
    coexist: bool,
) -> Result<Detail, Error> {
    let mut db = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let rows: Vec<StoredMetadata> = sqlx::query_as(&format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases
         WHERE code=$1 ORDER BY string_to_array(version,'.')::integer[] DESC",
    ))
    .bind(&code)
    .fetch_all(&mut *db)
    .await?;
    if rows.is_empty() {
        let sample = super::samples::inventory(&mut db, policy)
            .await?
            .remove(&code)
            .ok_or(Error::NotFound)?;
        db.commit().await?;
        return Ok(Detail {
            code,
            releases: vec![InventoryEntry::Sample(sample)],
            events: vec![],
        });
    }
    let watermark = policy.watermark().await?;
    let releases = present_all(&mut db, &rows, policy, watermark.as_ref(), coexist)
        .await?
        .into_iter()
        .map(InventoryEntry::Signed)
        .collect();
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

/// Resolve the committed activation and verify the exact signed archive again.
/// A browser module must also belong to a trusted executable publisher. A
/// template does not acquire that requirement merely by containing JSON data.
pub(super) async fn content(
    pool: &PgPool,
    policy: &ProviderPolicy,
    plugin: Option<&str>,
    digest: Option<&str>,
    code: &str,
    coexist: bool,
) -> Result<Vec<u8>, Error> {
    let mut db = pool.acquire().await?;
    let row: StoredMetadata = sqlx::query_as(&format!(
        "SELECT {RELEASE_FIELDS} FROM public.plugin_releases
         WHERE installed AND active AND NOT revoked
         AND ($1::text IS NULL OR code=$1) AND ($2::text IS NULL OR digest=$2)
         AND (code=$3 OR starts_with($3, code || '.'))"
    ))
    .bind(plugin)
    .bind(digest)
    .bind(code)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(Error::NotFound)?;
    let manifest = row.manifest().ok_or(Error::NotFound)?;
    if !coexist && manifest.requires_runtime()
        || coexist && !manifest.declarative() && !published(policy, &row.digest)
        || !manifest.declarative() && !policy.allowed(&row.code)
        || !manifest.host_supported(&policy.host_version)
            && !policy.forced(row.forced_host.as_deref())
        || policy
            .watermark()
            .await?
            .is_some_and(|index| index.is_revoked(&row.digest))
    {
        return Err(Error::NotFound);
    }
    let mut archive = row
        .verify(&mut db, policy, true)
        .await?
        .filter(|archive| archive.presets_supported)
        .ok_or(Error::NotFound)?;
    if digest.is_some() {
        archive.frontend.remove(code)
    } else {
        archive.templates.remove(code)
    }
    .ok_or(Error::NotFound)
}

/// Persist signed withdrawals even when the operator later removes the remote
/// origin. A repeated observation must not append a second receipt.
pub(super) async fn apply_revocations(pool: &PgPool, policy: &ProviderPolicy) -> Result<(), Error> {
    let Some(index) = policy.watermark().await? else {
        return Ok(());
    };
    let digests = index.revocations();
    if digests.is_empty() {
        return Ok(());
    }
    let mut db = pool.begin().await?;
    lock(&mut db).await?;
    sqlx::query(
        "WITH withdrawn AS (
            UPDATE public.plugin_releases SET active=false, revoked=true
            WHERE NOT revoked AND digest=ANY($1) RETURNING id
         )
         INSERT INTO public.plugin_events (release_id, operation, forced)
         SELECT id, 'revoked', false FROM withdrawn",
    )
    .bind(digests)
    .execute(&mut *db)
    .await?;
    db.commit().await?;
    Ok(())
}
