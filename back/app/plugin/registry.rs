//! Durable plugin registry changes under the shared PostgreSQL advisory lock.

use std::io::{BufRead, Write};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_database::{Connection, Postgres, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

use super::manifest::Manifest;
use super::registry_read::{RELEASE_FIELDS, disabled_samples, selections};

#[derive(Deserialize)]
struct Request {
    database: Settings,
    actor: Actor,
    operation: Operation,
}

#[derive(Deserialize)]
pub(super) struct Actor {
    pub(super) user_id: Option<i32>,
    pub(super) host_version: String,
    pub(super) host_revision: String,
    pub(super) host_identity: String,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Operation {
    Install(InstallRequest),
    Change {
        code: String,
        version: String,
        action: Action,
    },
    Revoke {
        digests: Vec<String>,
    },
    Sample {
        code: String,
        active: bool,
    },
    Reconcile {
        wait: bool,
        #[serde(default)]
        samples: bool,
    },
}

#[derive(Deserialize)]
struct InstallRequest {
    #[serde(flatten)]
    installation: Install,
    archive: String,
}

#[derive(Deserialize)]
pub(super) struct Install {
    pub(super) code: String,
    pub(super) version: String,
    pub(super) digest: String,
    pub(super) signer: String,
    pub(super) manifest: String,
    pub(super) presets: String,
    pub(super) forced_host: Option<String>,
}

#[derive(Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Activate,
    Deactivate,
    Remove,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Confirmation {
    Apply {
        #[serde(default)]
        forced: bool,
    },
    ActivationError,
}

#[derive(Deserialize)]
pub(super) struct Release {
    pub(super) id: i32,
    pub(super) code: String,
    pub(super) version: String,
    pub(super) digest: String,
    pub(super) signer: String,
    pub(super) manifest: String,
    pub(super) presets: String,
    pub(super) active: bool,
    pub(super) revoked: bool,
    pub(super) installed: bool,
    pub(super) forced_host: Option<String>,
}

pub(super) enum Failure {
    Rejected(&'static str),
    Invalid(&'static str),
    Sql(galaris_database::Error),
}

fn require_apply(confirmation: Confirmation) -> Result<()> {
    if matches!(confirmation, Confirmation::Apply { .. }) {
        Ok(())
    } else {
        Err("invalid plugin registry confirmation".into())
    }
}

impl From<galaris_database::Error> for Failure {
    fn from(error: galaris_database::Error) -> Self {
        Self::Sql(error)
    }
}

impl From<&'static str> for Failure {
    fn from(error: &'static str) -> Self {
        Self::Invalid(error)
    }
}

type Result<T> = std::result::Result<T, Failure>;
type Registry<'tx> = Transaction<'tx, Postgres>;

fn legacy_executable(manifest: &str) -> Result<bool> {
    let manifest: Manifest =
        serde_json::from_str(manifest).map_err(|_| "invalid registry manifest")?;
    Ok(manifest.legacy_executable())
}

fn require_supported_execution(manifest: &str) -> Result<()> {
    if legacy_executable(manifest)? {
        return Err(Failure::Rejected("legacy_executable"));
    }
    Ok(())
}

async fn release(registry: &mut Registry<'_>, code: &str, version: &str) -> Result<Value> {
    let sql = format!(
        "SELECT row_to_json(release)::text FROM (
            SELECT {RELEASE_FIELDS} FROM public.plugin_releases WHERE code = $1 AND version = $2
        ) AS release"
    );
    let raw: Option<String> = query_scalar(&sql)
        .bind(code)
        .bind(version)
        .fetch_optional(&mut **registry)
        .await?;
    raw.map(|raw| {
        serde_json::from_str(&raw).map_err(|_| Failure::Invalid("invalid plugin release"))
    })
    .transpose()
    .map(|release| release.unwrap_or(Value::Null))
}

async fn event(
    registry: &mut Registry<'_>,
    actor: &Actor,
    id: i32,
    operation: &str,
    forced: bool,
) -> Result<()> {
    query(
        "INSERT INTO public.plugin_events
           (release_id, user_id, operation, forced, host_version, host_revision, host_identity)
           VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(actor.user_id)
    .bind(operation)
    .bind(forced)
    .bind(forced.then_some(&actor.host_version))
    .bind(forced.then_some(&actor.host_revision))
    .bind(forced.then_some(&actor.host_identity))
    .execute(&mut **registry)
    .await?;
    Ok(())
}

fn confirm(
    input: &mut impl BufRead,
    output: &mut impl Write,
    prepared: Value,
) -> Result<Confirmation> {
    send(output, prepared)?;
    serde_json::from_value(receive(input)?)
        .map_err(|_| Failure::Invalid("invalid plugin confirmation"))
}

async fn install(
    registry: &mut Registry<'_>,
    actor: &Actor,
    request: InstallRequest,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    let install = request.installation;
    let archive = STANDARD
        .decode(request.archive)
        .map_err(|_| "invalid plugin archive encoding")?;
    if archive.len() > super::bundles::MAX_UPLOAD_BYTES || super::sha256(&archive) != install.digest
    {
        return Err("invalid plugin archive digest or size".into());
    }
    let admission = prepare_install(registry, &install).await?;
    require_apply(confirm(
        input,
        output,
        json!({"kind":"ready","release":admission.current}),
    )?)?;
    store_install(registry, actor, install, archive, admission).await
}

pub(super) struct InstallAdmission {
    current: Value,
    state: Option<Release>,
}

pub(super) async fn prepare_install(
    registry: &mut Registry<'_>,
    install: &Install,
) -> Result<InstallAdmission> {
    require_supported_execution(&install.manifest)?;
    let other_signer: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.plugin_releases WHERE code = $1 AND signer <> $2)",
    )
    .bind(&install.code)
    .bind(&install.signer)
    .fetch_one(&mut **registry)
    .await?;
    if other_signer {
        return Err(Failure::Rejected("publisher_conflict"));
    }
    let current = release(registry, &install.code, &install.version).await?;
    let state: Option<Release> =
        serde_json::from_value(current.clone()).map_err(|_| "invalid plugin installation state")?;
    if let Some(record) = &state {
        if record.digest != install.digest {
            return Err(Failure::Rejected("version_conflict"));
        }
        if record.revoked {
            return Err(Failure::Rejected("revoked"));
        }
    }
    Ok(InstallAdmission { current, state })
}

pub(super) async fn store_install(
    registry: &mut Registry<'_>,
    actor: &Actor,
    install: Install,
    archive: Vec<u8>,
    admission: InstallAdmission,
) -> Result<Value> {
    let InstallAdmission { current, state } = admission;
    let id = if let Some(record) = state {
        if record.installed && record.forced_host == install.forced_host {
            return Ok(current);
        }
        query(
            "UPDATE public.plugin_releases
               SET installed = true, archive = $2, presets = $3, forced_host = $4, active = $5
               WHERE id = $1",
        )
        .bind(record.id)
        .bind(&archive)
        .bind(&install.presets)
        .bind(&install.forced_host)
        .bind(record.active && record.forced_host == install.forced_host)
        .execute(&mut **registry)
        .await?;
        record.id
    } else {
        query_scalar("INSERT INTO public.plugin_releases
                      (code, version, digest, signer, manifest, presets, archive, installed, revoked, active, forced_host)
                      VALUES ($1, $2, $3, $4, $5, $6, $7, true, false, false, $8) RETURNING id")
            .bind(&install.code)
            .bind(&install.version)
            .bind(&install.digest)
            .bind(&install.signer)
            .bind(&install.manifest)
            .bind(&install.presets)
            .bind(&archive)
            .bind(&install.forced_host)
            .fetch_one(&mut **registry)
            .await?
    };
    event(
        registry,
        actor,
        id,
        "installed",
        install.forced_host.is_some(),
    )
    .await?;
    release(registry, &install.code, &install.version).await
}

pub(super) async fn lock(
    registry: &mut Registry<'_>,
) -> std::result::Result<(), galaris_database::Error> {
    query("SELECT pg_advisory_xact_lock(hashtextextended('plugin-releases', 0))")
        .execute(&mut **registry)
        .await?;
    Ok(())
}

async fn change(
    registry: &mut Registry<'_>,
    actor: &Actor,
    code: &str,
    version: &str,
    action: Action,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    let admission = prepare_change(registry, code, version, action).await?;
    let confirmation = confirm(
        input,
        output,
        json!({
            "kind":"ready", "release":admission.current,
            "previous_digest":admission.previous.as_ref().map(|(_, digest)| digest),
        }),
    )?;
    store_change(
        registry,
        actor,
        code,
        version,
        action,
        admission,
        confirmation,
    )
    .await
}

pub(super) struct ChangeAdmission {
    current: Value,
    pub(super) record: Release,
    pub(super) previous: Option<(i32, String)>,
}

pub(super) async fn prepare_change(
    registry: &mut Registry<'_>,
    code: &str,
    version: &str,
    action: Action,
) -> Result<ChangeAdmission> {
    let current = release(registry, code, version).await?;
    if current.is_null() {
        return Err(Failure::Rejected("not_found"));
    }
    let record: Release =
        serde_json::from_value(current.clone()).map_err(|_| "invalid plugin selection state")?;
    let previous: Option<(i32, String)> = if action == Action::Activate {
        if !record.installed {
            return Err(Failure::Rejected("not_installed"));
        }
        if record.revoked {
            return Err(Failure::Rejected("revoked"));
        }
        require_supported_execution(&record.manifest)?;
        query("SELECT id, digest FROM public.plugin_releases WHERE code = $1 AND active")
            .bind(code)
            .map(|row: galaris_database::PgRow| {
                use galaris_database::Row;
                Ok::<_, galaris_database::Error>((row.try_get("id")?, row.try_get("digest")?))
            })
            .fetch_optional(&mut **registry)
            .await?
            .transpose()?
    } else {
        None
    };
    if action == Action::Remove && record.active {
        return Err(Failure::Rejected("deactivate_first"));
    }
    Ok(ChangeAdmission {
        current,
        record,
        previous,
    })
}

pub(super) async fn store_change(
    registry: &mut Registry<'_>,
    actor: &Actor,
    code: &str,
    version: &str,
    action: Action,
    admission: ChangeAdmission,
    confirmation: Confirmation,
) -> Result<Value> {
    let ChangeAdmission {
        current,
        record,
        previous,
    } = admission;
    match (action, confirmation) {
        (Action::Activate, Confirmation::ActivationError) => {
            event(registry, actor, record.id, "activation_error", false).await?;
        }
        (Action::Activate, Confirmation::Apply { forced }) => {
            if forced && record.forced_host.as_deref() != Some(&actor.host_identity) {
                return Err("invalid plugin host confirmation".into());
            }
            if let Some((id, _)) = previous
                && id != record.id
            {
                set_active(registry, id, false).await?;
                event(registry, actor, id, "deactivated", false).await?;
            }
            set_active(registry, record.id, true).await?;
            event(registry, actor, record.id, "activated", forced).await?;
        }
        (Action::Deactivate, Confirmation::Apply { .. }) if record.active => {
            set_active(registry, record.id, false).await?;
            event(registry, actor, record.id, "deactivated", false).await?;
        }
        (Action::Remove, Confirmation::Apply { .. }) if record.installed => {
            query("UPDATE public.plugin_releases
                   SET installed = false, archive = NULL, presets = '[]', forced_host = NULL WHERE id = $1")
                .bind(record.id)
                .execute(&mut **registry)
                .await?;
            event(registry, actor, record.id, "removed", false).await?;
        }
        (_, Confirmation::Apply { .. }) => return Ok(current),
        _ => return Err("invalid plugin selection confirmation".into()),
    }
    release(registry, code, version).await
}

async fn set_active(registry: &mut Registry<'_>, id: i32, active: bool) -> Result<()> {
    query("UPDATE public.plugin_releases SET active = $2 WHERE id = $1")
        .bind(id)
        .bind(active)
        .execute(&mut **registry)
        .await?;
    Ok(())
}

async fn revoke(
    registry: &mut Registry<'_>,
    actor: &Actor,
    digests: Vec<String>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    let pending: Vec<String> = query_scalar(
        "SELECT DISTINCT digest FROM public.plugin_releases WHERE digest = ANY($1) AND NOT revoked",
    )
    .bind(&digests)
    .fetch_all(&mut **registry)
    .await?;
    require_apply(confirm(
        input,
        output,
        json!({"kind":"ready","revoked":pending}),
    )?)?;
    apply_revocations(registry, pending, actor.user_id).await?;
    Ok(Value::Null)
}

/// Caller owns the existing registry lock and has validated the signed watermark.
pub(super) async fn apply_revocations(
    registry: &mut Registry<'_>,
    digests: Vec<String>,
    user_id: Option<i32>,
) -> std::result::Result<u64, galaris_database::Error> {
    let updated = query(
        "WITH revoked AS (
              UPDATE public.plugin_releases SET revoked = true, active = false
              WHERE digest = ANY($1) AND NOT revoked RETURNING id
           )
           INSERT INTO public.plugin_events (release_id, user_id, operation, forced)
           SELECT id, $2, 'revoked', false FROM revoked",
    )
    .bind(digests)
    .bind(user_id)
    .execute(&mut **registry)
    .await?;
    Ok(updated.rows_affected())
}

async fn sample(
    registry: &mut Registry<'_>,
    code: &str,
    active: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    let managed: bool =
        query_scalar("SELECT EXISTS(SELECT 1 FROM public.plugin_releases WHERE code = $1)")
            .bind(code)
            .fetch_one(&mut **registry)
            .await?;
    if managed {
        return Err(Failure::Rejected("preview_changed"));
    }
    let selected: Option<bool> =
        query_scalar("SELECT active FROM public.plugin_development_samples WHERE code = $1")
            .bind(code)
            .fetch_optional(&mut **registry)
            .await?;
    let selected = selected.unwrap_or(true);
    require_apply(confirm(
        input,
        output,
        json!({"kind":"ready","sample_active":selected}),
    )?)?;
    if selected != active {
        query(
            "INSERT INTO public.plugin_development_samples (code, active) VALUES ($1, $2)
               ON CONFLICT (code) DO UPDATE SET active = EXCLUDED.active",
        )
        .bind(code)
        .bind(active)
        .execute(&mut **registry)
        .await?;
    }
    Ok(Value::Null)
}

async fn registry(
    registry: &mut Registry<'_>,
    actor: &Actor,
    operation: Operation,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value> {
    let locked = if matches!(&operation, Operation::Reconcile { wait: false, .. }) {
        query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended('plugin-releases', 0))")
            .fetch_one(&mut **registry)
            .await?
    } else {
        lock(registry).await?;
        true
    };
    match operation {
        Operation::Install(request) => install(registry, actor, request, input, output).await,
        Operation::Change {
            code,
            version,
            action,
        } => change(registry, actor, &code, &version, action, input, output).await,
        Operation::Revoke { digests } => revoke(registry, actor, digests, input, output).await,
        Operation::Sample { code, active } => sample(registry, &code, active, input, output).await,
        Operation::Reconcile { samples, .. } => {
            let disabled = if locked {
                for selection in selections(registry, true).await? {
                    let record: Release = Release::deserialize(&selection)
                        .map_err(|_| "invalid plugin selection state")?;
                    if legacy_executable(&record.manifest)? {
                        set_active(registry, record.id, false).await?;
                        event(registry, actor, record.id, "deactivated", false).await?;
                    } else {
                        send(output, json!({"kind":"selection","release":selection}))?;
                    }
                }
                if samples {
                    disabled_samples(registry).await?
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            require_apply(confirm(
                input,
                output,
                json!({"kind":"ready","locked":locked,"disabled_samples":disabled}),
            )?)?;
            Ok(Value::Null)
        }
    }
}

async fn execute(request: Request, input: &mut impl BufRead, output: &mut impl Write) -> Value {
    let database = request.database;
    let mut connection = match database.connect_for_write("galaris-plugin-registry").await {
        Ok(connection) => connection,
        Err(error) => return json!({"kind":"failed","reason":error}),
    };
    let mut transaction = match connection.begin().await {
        Ok(transaction) => transaction,
        Err(error) => return json!({"kind":"failed","reason":database.diagnostic(&error)}),
    };
    match registry(
        &mut transaction,
        &request.actor,
        request.operation,
        input,
        output,
    )
    .await
    {
        Ok(release) => match transaction.commit().await {
            Ok(()) => json!({"kind":"finished","release":release}),
            Err(error) => {
                json!({"kind":"failed","reason":format!("commit plugin registry: {}", database.diagnostic(&error))})
            }
        },
        Err(failure) => {
            let frame = match failure {
                Failure::Rejected(code) => json!({"kind":"rejected","code":code}),
                Failure::Invalid(reason) => json!({"kind":"failed","reason":reason}),
                Failure::Sql(error) => {
                    json!({"kind":"failed","reason":database.diagnostic(&error)})
                }
            };
            match transaction.rollback().await {
                Ok(()) => frame,
                Err(error) => json!({"kind":"failed","reason":format!(
                    "plugin registry: {}; rollback: {}", frame["reason"].as_str().or(frame["code"].as_str()).unwrap_or("failed"),
                    database.diagnostic(&error)
                )}),
            }
        }
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> std::result::Result<(), String> {
    let request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid plugin registry request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let frame = runtime.block_on(execute(request, input, output));
    send(output, frame).map_err(str::to_owned)
}
