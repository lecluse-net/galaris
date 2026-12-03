//! Read-only projections of the durable plugin registry.

use std::{
    collections::BTreeMap,
    io::{BufRead, Write},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{
    Connection, Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    VerificationError,
    admin::CatalogueRevocations,
    bundles::{MAX_UPLOAD_BYTES, VerifiedArchive, verify_bytes},
    document_projection::HostPolicy,
    manifest::{Manifest, canonical_manifest},
};

pub(super) const RELEASE_FIELDS: &str =
    "id, code, version, signer, digest, manifest, presets, installed, revoked, active, forced_host";
const VERSION_ORDER: &str = "string_to_array(version, '.')::integer[] DESC";
const MAX_ARCHIVE_BYTES: i32 = 2 * 1024 * 1024;
type Registry<'tx> = Transaction<'tx, Postgres>;

#[derive(Deserialize)]
struct Request {
    database: Settings,
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Operation {
    Inventory,
    Detail {
        code: String,
    },
    Presets {
        sample_codes: Vec<String>,
    },
    Selected {
        code: String,
    },
    Archive {
        id: i32,
        digest: String,
        require_active: bool,
        wasm_qualification: Option<WasmQualification>,
    },
}

#[derive(Deserialize)]
struct WasmQualification {
    publishers: BTreeMap<String, String>,
    executable_publishers: Vec<String>,
}

pub(super) struct StoredArchive {
    pub(super) bytes: Vec<u8>,
    pub(super) code: String,
    pub(super) version: String,
    pub(super) signer: String,
    pub(super) manifest: String,
}

pub(super) fn verified_archive(
    stored: &StoredArchive,
    digest: &str,
    publishers: &BTreeMap<String, String>,
) -> Result<VerifiedArchive, VerificationError> {
    let bundle = verify_bytes(&stored.bytes, publishers)?;
    let expected_manifest = serde_json::from_str::<Manifest>(&stored.manifest)
        .ok()
        .and_then(|manifest| canonical_manifest(&manifest).ok());
    if bundle.digest != digest
        || bundle.signer != stored.signer
        || bundle.parsed.identity() != (stored.code.as_str(), stored.version.as_str())
        || expected_manifest.is_none()
        || canonical_manifest(&bundle.parsed).ok() != expected_manifest
    {
        return Err(VerificationError::InvalidBundle);
    }
    Ok(bundle)
}

/// Reuse the same durable receipt, executable trust and revocation boundary
/// for all native owners. Inspect metadata before loading large archive bytes.
pub(super) async fn selected_executables<T: Send + 'static>(
    db: &mut PgConnection,
    policy: &HostPolicy,
    revocations: &CatalogueRevocations,
    digest: Option<&str>,
    matches: impl Fn(&Manifest) -> bool + Send,
    prepare: impl Fn(&VerifiedArchive) -> Option<T> + Clone + Send + 'static,
) -> Result<Vec<T>, Error> {
    if policy.executable.is_empty() || policy.publishers.is_empty() {
        return Ok(Vec::new());
    }
    let rows = query(
        "SELECT id, manifest, digest, forced_host FROM public.plugin_releases AS release
         WHERE active AND installed AND NOT revoked
           AND split_part(code, '.', 1) = ANY($1)
           AND ($2::TEXT IS NULL OR digest = $2)
           AND 'activated' = (
               SELECT event.operation FROM public.plugin_events AS event
               WHERE event.release_id = release.id AND event.operation <> 'activation_error'
               ORDER BY event.id DESC LIMIT 1
           )
         ORDER BY code",
    )
    .bind(policy.executable.iter().cloned().collect::<Vec<_>>())
    .bind(digest)
    .try_map(|row| {
        Ok((
            row.try_get::<i32, _>("id")?,
            row.try_get::<String, _>("manifest")?,
            row.try_get::<String, _>("digest")?,
            row.try_get::<Option<String>, _>("forced_host")?,
        ))
    })
    .fetch_all(&mut *db)
    .await?;
    let rows = rows
        .into_iter()
        .filter(|(_, manifest, _, forced)| {
            serde_json::from_str::<Manifest>(manifest).is_ok_and(|manifest| {
                matches(&manifest)
                    && (manifest.host_supported(policy.version())
                        || forced.is_some() && forced.as_deref() == policy.forced_host.as_deref())
            })
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let Ok(revoked) = revocations.cached().await else {
        // A corrupt watermark can never republish an executable release.
        return Ok(Vec::new());
    };
    let mut result = Vec::new();
    for (id, _, digest, _) in rows {
        if revoked.contains(&digest) {
            continue;
        }
        let stored = query(
            "SELECT archive, code, version, signer, manifest FROM public.plugin_releases
             WHERE id = $1 AND octet_length(archive) <= $2",
        )
        .bind(id)
        .bind(MAX_UPLOAD_BYTES as i32)
        .try_map(|row| {
            Ok(StoredArchive {
                bytes: row.try_get("archive")?,
                code: row.try_get("code")?,
                version: row.try_get("version")?,
                signer: row.try_get("signer")?,
                manifest: row.try_get("manifest")?,
            })
        })
        .fetch_optional(&mut *db)
        .await?;
        let Some(stored) = stored else {
            continue;
        };
        let publishers = policy.publishers.clone();
        let prepare = prepare.clone();
        let selection = tokio::task::spawn_blocking(move || {
            prepare(&verified_archive(&stored, &digest, &publishers).ok()?)
        })
        .await
        .map_err(|_| Error::Protocol("Plugin selection preparation did not complete".to_owned()))?;
        result.extend(selection);
    }
    Ok(result)
}

fn prepare_archive(stored: StoredArchive, digest: &str, qualification: WasmQualification) -> Value {
    let reject = |code| json!({"kind":"rejected", "code":code});
    let bundle = match verified_archive(&stored, digest, &qualification.publishers) {
        Ok(bundle) => bundle,
        Err(code) => return reject(code),
    };
    let publisher = stored
        .code
        .split_once('.')
        .map(|(publisher, _)| publisher)
        .unwrap_or_default();
    if !bundle.parsed.executable()
        || bundle.parsed.legacy_executable()
        || !qualification
            .executable_publishers
            .iter()
            .any(|allowed| allowed == publisher)
    {
        return reject(VerificationError::InvalidBundle);
    }
    match bundle.qualify_wasm() {
        Ok(()) => json!({"kind":"prepared", "bundle":bundle.wire()}),
        Err(reason) => json!({"kind":"wasm_rejected", "reason":reason}),
    }
}

fn decode_rows<T: DeserializeOwned>(rows: Vec<String>) -> Result<Vec<T>, Error> {
    rows.into_iter()
        .map(|row| serde_json::from_str(&row).map_err(|error| Error::Decode(Box::new(error))))
        .collect()
}

pub(super) async fn inventory_rows<T: DeserializeOwned>(
    connection: &mut PgConnection,
) -> Result<Vec<T>, Error> {
    let sql = format!(
        "SELECT row_to_json(release)::text FROM (
            SELECT DISTINCT ON (code) {RELEASE_FIELDS} FROM public.plugin_releases
            ORDER BY code, active DESC, installed DESC, {VERSION_ORDER}
         ) AS release ORDER BY release.code"
    );
    decode_rows(query_scalar(&sql).fetch_all(connection).await?)
}

pub(super) async fn release_rows<T: DeserializeOwned>(
    connection: &mut PgConnection,
    code: &str,
) -> Result<Vec<T>, Error> {
    let sql = format!(
        "SELECT row_to_json(release)::text FROM (
            SELECT {RELEASE_FIELDS} FROM public.plugin_releases WHERE code = $1
        ) AS release ORDER BY {VERSION_ORDER}"
    );
    decode_rows(query_scalar(&sql).bind(code).fetch_all(connection).await?)
}

pub(super) async fn event_rows<T: DeserializeOwned>(
    connection: &mut PgConnection,
    code: &str,
) -> Result<Vec<T>, Error> {
    decode_rows(
        query_scalar(
            "SELECT row_to_json(entry)::text FROM (
                SELECT release.version, event.operation, event.occurred_at, event.forced
                FROM public.plugin_events AS event
                JOIN public.plugin_releases AS release ON event.release_id = release.id
                WHERE release.code = $1 ORDER BY event.id DESC LIMIT 50
            ) AS entry",
        )
        .bind(code)
        .fetch_all(connection)
        .await?,
    )
}

pub(super) async fn selections(
    registry: &mut Registry<'_>,
    installed_only: bool,
) -> Result<Vec<Value>, Error> {
    let sql = format!(
        "SELECT row_to_json(release)::text FROM (
            SELECT {RELEASE_FIELDS} FROM public.plugin_releases WHERE active
              AND (NOT $1 OR (installed AND NOT revoked)) ORDER BY code
        ) AS release"
    );
    decode_rows(
        query_scalar(&sql)
            .bind(installed_only)
            .fetch_all(&mut **registry)
            .await?,
    )
}

pub(super) async fn disabled_samples(registry: &mut Registry<'_>) -> Result<Vec<String>, Error> {
    query_scalar(
        "SELECT code FROM public.plugin_development_samples WHERE NOT active ORDER BY code",
    )
    .fetch_all(&mut **registry)
    .await
}

async fn presets(registry: &mut Registry<'_>, sample_codes: Vec<String>) -> Result<Value, Error> {
    let releases = selections(registry, false).await?;
    let managed: Vec<String> = if sample_codes.is_empty() {
        Vec::new()
    } else {
        query_scalar("SELECT DISTINCT code FROM public.plugin_releases WHERE code = ANY($1)")
            .bind(sample_codes)
            .fetch_all(&mut **registry)
            .await?
    };
    Ok(json!({"releases":releases,"managed_samples":managed}))
}

async fn selected(registry: &mut Registry<'_>, code: &str) -> Result<Value, Error> {
    let sql = format!(
        "SELECT row_to_json(release)::text FROM (
            SELECT {RELEASE_FIELDS} FROM public.plugin_releases WHERE code = $1 AND active
        ) AS release"
    );
    let row: Option<String> = query_scalar(&sql)
        .bind(code)
        .fetch_optional(&mut **registry)
        .await?;
    row.map(|row| serde_json::from_str(&row).map_err(|error| Error::Decode(Box::new(error))))
        .transpose()
        .map(|release| release.unwrap_or(Value::Null))
}

async fn archive(
    registry: &mut Registry<'_>,
    id: i32,
    digest: &str,
    require_active: bool,
    qualification: Option<WasmQualification>,
) -> Result<Value, Error> {
    let stored = query(
        "SELECT archive, code, version, signer, manifest FROM public.plugin_releases
         WHERE id = $1 AND digest = $2 AND installed AND NOT revoked
           AND (NOT $3 OR active) AND octet_length(archive) <= $4",
    )
    .bind(id)
    .bind(digest)
    .bind(require_active)
    .bind(MAX_ARCHIVE_BYTES)
    .try_map(|row| {
        Ok(StoredArchive {
            bytes: row.try_get("archive")?,
            code: row.try_get("code")?,
            version: row.try_get("version")?,
            signer: row.try_get("signer")?,
            manifest: row.try_get("manifest")?,
        })
    })
    .fetch_optional(&mut **registry)
    .await?;
    let Some(stored) = stored else {
        return Ok(Value::Null);
    };
    Ok(match qualification {
        Some(qualification) => prepare_archive(stored, digest, qualification),
        None => json!(STANDARD.encode(stored.bytes)),
    })
}

async fn read(registry: &mut Registry<'_>, operation: Operation) -> Result<Value, Error> {
    match operation {
        Operation::Inventory => Ok(json!(inventory_rows::<Value>(registry).await?)),
        Operation::Detail { code } => {
            let releases = release_rows::<Value>(registry, &code).await?;
            let events = event_rows::<Value>(registry, &code).await?;
            Ok(json!({"releases":releases,"events":events}))
        }
        Operation::Presets { sample_codes } => presets(registry, sample_codes).await,
        Operation::Selected { code } => selected(registry, &code).await,
        Operation::Archive {
            id,
            digest,
            require_active,
            wasm_qualification,
        } => archive(registry, id, &digest, require_active, wasm_qualification).await,
    }
}

async fn execute(request: Request) -> Result<Value, String> {
    let database = &request.database;
    let mut connection = database
        .connect_read_only("galaris-plugin-registry-read")
        .await?;
    let mut registry = connection
        .begin()
        .await
        .map_err(|error| database.diagnostic(&error))?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *registry)
        .await
        .map_err(|error| database.diagnostic(&error))?;
    let result = read(&mut registry, request.operation)
        .await
        .map_err(|error| database.diagnostic(&error))?;
    registry
        .commit()
        .await
        .map_err(|error| database.diagnostic(&error))?;
    Ok(result)
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid plugin registry read request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    send(output, runtime.block_on(execute(request))?).map_err(str::to_owned)
}
