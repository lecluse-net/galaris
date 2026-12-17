//! Revisioned execution policies shared by settings and execution admission.

use std::collections::{BTreeMap, BTreeSet};

use super::ExecutionHost;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction, types::Json};
use uuid::Uuid;

use crate::{
    app::{
        agent::{DEFAULT_CREATION_DRIVER, preparation::DriverInfo},
        dispatch::{DriverPolicy, Effort},
        harness::claude_execution::runtime_unavailability,
    },
    core::http::AppState,
};

const CONFIGURABLE: &[&str] = &[
    "execute",
    "streaming",
    "cancellation",
    "taskless_runs",
    "resume",
    "voice_calling",
    "file_tools",
    "console_execution",
    "status",
    "start",
    "stop",
    "restart",
    "update",
    "logs",
    "refresh",
];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ExecutionPolicy {
    pub disabled_capabilities: BTreeSet<String>,
    pub max_parallel_work_items: Option<i64>,
    pub stream_close_timeout_seconds: f64,
    pub execution_timeout_seconds: Option<f64>,
    pub idle_timeout_seconds: Option<f64>,
    pub max_message_bytes: u64,
    pub max_result_bytes: u64,
    pub max_stream_bytes: u64,
}

impl Default for ExecutionPolicy {
    fn default() -> Self {
        Self {
            disabled_capabilities: BTreeSet::new(),
            max_parallel_work_items: None,
            stream_close_timeout_seconds: 5.0,
            execution_timeout_seconds: None,
            idle_timeout_seconds: None,
            max_message_bytes: 1_000_000,
            max_result_bytes: 16_000_000,
            max_stream_bytes: 64_000_000,
        }
    }
}

impl ExecutionPolicy {
    fn validate(&self) -> Result<(), Error> {
        let duration = |seconds: f64, maximum: f64| seconds > 0.0 && seconds <= maximum;
        if self
            .max_parallel_work_items
            .is_some_and(|limit| !(1..=100).contains(&limit))
            || !duration(self.stream_close_timeout_seconds, 120.0)
            || self
                .execution_timeout_seconds
                .is_some_and(|seconds| !duration(seconds, 86400.0))
            || self
                .idle_timeout_seconds
                .is_some_and(|seconds| !duration(seconds, 3600.0))
            || !(1024..=4_000_000).contains(&self.max_message_bytes)
            || !(1024..=64_000_000).contains(&self.max_result_bytes)
            || !(1024..=256_000_000).contains(&self.max_stream_bytes)
            || self
                .disabled_capabilities
                .iter()
                .any(|name| !CONFIGURABLE.contains(&name.as_str()))
        {
            return Err(Error::InvalidPolicy);
        }
        Ok(())
    }

    fn from_storage(mut value: Value) -> Result<Self, Error> {
        if let Some(fields) = value.as_object_mut()
            && let Some(legacy) = fields.remove("max_parallel_tasks")
        {
            fields.entry("max_parallel_work_items").or_insert(legacy);
        }
        let policy: Self = serde_json::from_value(value).map_err(|_| Error::InvalidStoredPolicy)?;
        policy.validate().map_err(|_| Error::InvalidStoredPolicy)?;
        Ok(policy)
    }
}

#[derive(Debug)]
pub(super) enum Error {
    UnknownProvider,
    InvalidPolicy,
    InvalidStoredPolicy,
    Conflict,
    Database(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

#[derive(Debug)]
pub(crate) enum ReadError {
    InvalidStoredPolicy,
    Database(sqlx::Error),
}

const INTERNAL: &str = "internal";
const CLAUDE: &str = "claude_embedded";
const EMBEDDED: &[&str] = &[INTERNAL, CLAUDE];
type StoredPolicies = BTreeMap<String, (i32, Value)>;

async fn stored_policies(
    db: &mut PgConnection,
    codes: &[&str],
    lock: &'static str,
) -> Result<StoredPolicies, sqlx::Error> {
    let rows = sqlx::query_as::<_, (String, i32, Value)>(&format!(
        "SELECT provider_code, revision, policy FROM public.harness_execution_configurations
         WHERE provider_code = ANY($1) AND deleted_at IS NULL ORDER BY provider_code {lock}",
    ))
    .bind(codes)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(code, revision, policy)| (code, (revision, policy)))
        .collect())
}

fn stored_policy(row: Option<&(i32, Value)>) -> Result<ExecutionPolicy, Error> {
    row.map(|(_, policy)| ExecutionPolicy::from_storage(policy.clone()))
        .transpose()
        .map(Option::unwrap_or_default)
}

fn effective_policy(code: &str, rows: &StoredPolicies) -> Result<(i32, ExecutionPolicy), Error> {
    let own = rows.get(code);
    // Both embedded drivers use the same limits and revision. Keep their
    // existing driver-specific capability restrictions.
    let limits = if EMBEDDED.contains(&code) {
        rows.get(INTERNAL).or_else(|| rows.get(CLAUDE))
    } else {
        own
    };
    let mut policy = stored_policy(limits)?;
    policy.disabled_capabilities = stored_policy(own)?.disabled_capabilities;
    Ok((limits.map_or(0, |(revision, _)| *revision), policy))
}

/// Describe the capabilities of the target's native driver. Stored legacy
/// controls can restrict the provider, never enable unsupported tools.
pub(crate) async fn native_capabilities(
    tx: &mut Transaction<'_, Postgres>,
    driver: &str,
) -> Result<BTreeSet<&'static str>, ReadError> {
    effective_capabilities(tx, driver, ExecutionHost::Native).await
}

/// Administrative projection while the Python worker owns execution. These
/// capabilities must never be used to admit a native Rust operation.
pub(crate) async fn python_capabilities(
    tx: &mut Transaction<'_, Postgres>,
    driver: &str,
) -> Result<BTreeSet<&'static str>, ReadError> {
    effective_capabilities(tx, driver, ExecutionHost::Python).await
}

async fn effective_capabilities(
    tx: &mut Transaction<'_, Postgres>,
    driver: &str,
    host: ExecutionHost,
) -> Result<BTreeSet<&'static str>, ReadError> {
    let Some(provider) = PROVIDERS.iter().find(|p| p.driver == driver) else {
        return Ok(BTreeSet::new());
    };
    let policy = load_for_execution(tx, provider.code).await?;
    Ok(enabled_capabilities(provider, &policy, host))
}

fn enabled_capabilities(
    provider: &Provider,
    policy: &ExecutionPolicy,
    host: ExecutionHost,
) -> BTreeSet<&'static str> {
    let mut enabled = provider.implemented(host);
    enabled.retain(|name| !policy.disabled_capabilities.contains(*name));
    if !enabled.contains("execute") {
        enabled.clear();
    }
    enabled
}

pub(crate) async fn load_for_execution(
    tx: &mut Transaction<'_, Postgres>,
    provider_code: &str,
) -> Result<ExecutionPolicy, ReadError> {
    revisioned_policy_for_execution(tx, provider_code)
        .await
        .map(|(_, policy)| policy)
}

/// Bind a direct execution to one consistent revision of the installed driver,
/// its enabled capabilities and its limits, using the catalogue's policy.
pub(crate) async fn direct_internal_target(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(String, ExecutionPolicy, BTreeSet<&'static str>), ReadError> {
    let provider = PROVIDERS
        .iter()
        .find(|p| p.driver == INTERNAL)
        .ok_or(ReadError::InvalidStoredPolicy)?;
    let (revision, policy) = revisioned_policy_for_execution(tx, provider.code).await?;
    let enabled = enabled_capabilities(provider, &policy, ExecutionHost::Native);
    Ok((format!("driver:{INTERNAL}:{revision}"), policy, enabled))
}

async fn revisioned_policy_for_execution(
    tx: &mut Transaction<'_, Postgres>,
    provider_code: &str,
) -> Result<(i32, ExecutionPolicy), ReadError> {
    let own = [provider_code];
    let codes = if EMBEDDED.contains(&provider_code) {
        EMBEDDED
    } else {
        &own
    };
    let rows = stored_policies(tx, codes, "FOR SHARE")
        .await
        .map_err(ReadError::Database)?;
    effective_policy(provider_code, &rows).map_err(|_| ReadError::InvalidStoredPolicy)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    expected_revision: i32,
    policy: ExecutionPolicy,
}

pub(super) struct Provider {
    pub(super) code: &'static str,
    pub(super) label: &'static str,
    pub(super) driver: &'static str,
    pub(super) capabilities: &'static [&'static str],
    pub(super) max_parallel_tasks: Option<i64>,
    stored_controls: &'static [&'static str],
    declared_driver: Option<DriverDeclaration>,
}

struct DriverDeclaration {
    label_key: &'static str,
    manages_runtime: bool,
    runtime: DriverRuntime,
}

#[derive(Clone, Copy)]
enum DriverRuntime {
    Native,
    ClaudeEmbedded,
    External,
}

#[derive(Clone, Copy)]
struct Readiness {
    configured: bool,
    reason: Option<&'static str>,
}

const NETWORK_CONTROLS: &[&str] = &["execute", "streaming", "cancellation", "resume"];

// The provider codes and configurable policy values survive a backend change.
// Preserving a stored control does not claim that Rust already implements it.
pub(super) const PROVIDERS: &[Provider] = &[
    Provider {
        code: "internal",
        label: "agent.harnessInternal",
        driver: "internal",
        capabilities: &[
            "execute",
            "streaming",
            "cancellation",
            "local_interrupt",
            "taskless_runs",
            "console_execution",
        ],
        stored_controls: &["resume", "voice_calling", "file_tools"],
        max_parallel_tasks: None,
        declared_driver: Some(DriverDeclaration {
            label_key: "agent.harnessInternal",
            manages_runtime: false,
            runtime: DriverRuntime::Native,
        }),
    },
    Provider {
        code: "claude_embedded",
        label: "agent.harnessClaudeEmbedded",
        driver: "claude_embedded",
        capabilities: &[
            "execute",
            "streaming",
            "cancellation",
            "local_interrupt",
            "checkpoints",
            "resume",
            "console_execution",
        ],
        stored_controls: &[],
        max_parallel_tasks: Some(1),
        declared_driver: Some(DriverDeclaration {
            label_key: "agent.harnessClaudeEmbedded",
            manages_runtime: false,
            runtime: DriverRuntime::ClaudeEmbedded,
        }),
    },
    Provider {
        code: "openai_messages",
        label: "OpenAI Messages",
        driver: "openai_messages",
        capabilities: &["execute","streaming"],
        stored_controls: NETWORK_CONTROLS,
        max_parallel_tasks: Some(1),
        declared_driver: Some(DriverDeclaration {
            label_key: "agent.driverOpenAIMessages",
            manages_runtime: false,
            runtime: DriverRuntime::External,
        }),
    },
];

#[derive(Serialize)]
struct PipelinePolicy {
    use_planner: bool,
    execution_efforts: Vec<Effort>,
    uses_llm_calls: bool,
}

impl Provider {
    pub(super) fn implemented(&self, host: ExecutionHost) -> BTreeSet<&'static str> {
        let mut supported: BTreeSet<_> = self.capabilities.iter().copied().collect();
        if host == ExecutionHost::Python {
            // These declarations describe the worker in charge of the shared
            // policy during coexistence, independently of native readiness.
            supported.extend(self.stored_controls.iter().copied());
            supported.extend([
                "local_interrupt",
                "checkpoints",
                "semantic_events",
                "normalized_usage",
            ]);
            if EMBEDDED.contains(&self.code) {
                supported.insert("structured_tool_events");
            }
        }
        supported
    }

    fn allows_restricting(&self, name: &str) -> bool {
        self.capabilities.contains(&name) || self.stored_controls.contains(&name)
    }

    fn pipeline(&self) -> PipelinePolicy {
        let policy =
            DriverPolicy::for_driver(Some(self.driver)).expect("declared Harness driver policy");
        let mut execution_efforts = vec![Effort::Standard];
        if policy.supports_high_effort {
            execution_efforts.push(Effort::High);
        }
        PipelinePolicy {
            use_planner: policy.use_planner,
            execution_efforts,
            uses_llm_calls: policy.uses_llm_calls,
        }
    }
}

fn describe_drivers(claude: Readiness) -> Vec<DriverInfo> {
    PROVIDERS
        .iter()
        .filter_map(|provider| {
            let declaration = provider.declared_driver.as_ref()?;
            let (transport, readiness) = match declaration.runtime {
                DriverRuntime::Native => (
                    "embedded",
                    Readiness {
                        configured: true,
                        reason: None,
                    },
                ),
                DriverRuntime::ClaudeEmbedded => ("embedded", claude),
                DriverRuntime::External => (
                    "",
                    Readiness {
                        configured: true,
                        reason: None,
                    },
                ),
            };
            let ready = readiness.configured && readiness.reason.is_none();
            let pipeline = provider.pipeline();
            let mut execution_efforts = pipeline
                .execution_efforts
                .into_iter()
                .map(|effort| match effort {
                    Effort::Standard => "standard",
                    Effort::High => "high",
                })
                .collect::<Vec<_>>();
            execution_efforts.sort_unstable();
            Some(DriverInfo {
                name: provider.driver,
                label_key: declaration.label_key,
                available: ready,
                manages_runtime: declaration.manages_runtime,
                transport,
                default_for_creation: provider.driver == DEFAULT_CREATION_DRIVER,
                enabled: true,
                configured: readiness.configured,
                ready,
                reason: readiness.reason,
                // The catalogue describes driver interfaces. A particular remote
                // assignment still needs its own effective capability for each.
                supports_streaming: matches!(declaration.runtime, DriverRuntime::External)
                    || provider.capabilities.contains(&"streaming"),
                supports_cancellation: matches!(declaration.runtime, DriverRuntime::External)
                    || provider.capabilities.contains(&"cancellation"),
                use_planner: pipeline.use_planner,
                execution_efforts,
                uses_llm_calls: pipeline.uses_llm_calls,
            })
        })
        .collect()
}

pub(crate) fn driver_catalogue(state: &AppState) -> Vec<DriverInfo> {
    execution_drivers(state.encryption.is_some())
}

pub(super) fn execution_drivers(configured: bool) -> Vec<DriverInfo> {
    describe_drivers(Readiness {
        configured,
        reason: runtime_unavailability(configured),
    })
}

#[derive(Serialize)]
pub(super) struct PipelineOption {
    provider_code: &'static str,
    label: &'static str,
    pipeline_policy: PipelinePolicy,
}

pub(super) fn pipeline_options() -> Vec<PipelineOption> {
    PROVIDERS
        .iter()
        .map(|provider| PipelineOption {
            provider_code: provider.code,
            label: provider.label,
            pipeline_policy: provider.pipeline(),
        })
        .collect()
}

#[derive(Serialize)]
struct Descriptor {
    schema_version: &'static str,
    implemented: BTreeSet<&'static str>,
    configurable: BTreeSet<&'static str>,
    configured: BTreeSet<&'static str>,
    verified: BTreeSet<&'static str>,
    effective: BTreeSet<&'static str>,
    unavailable: BTreeMap<&'static str, &'static str>,
    policy: ExecutionPolicy,
    revision: i32,
}

#[derive(Serialize)]
pub(super) struct Configuration {
    provider_code: &'static str,
    label: &'static str,
    revision: i32,
    descriptor: Descriptor,
    pipeline_policy: PipelinePolicy,
}

fn describe(
    provider: &Provider,
    policy: ExecutionPolicy,
    revision: i32,
    host: ExecutionHost,
) -> Configuration {
    let implemented = provider.implemented(host);
    let configurable = implemented
        .iter()
        .copied()
        .filter(|name| CONFIGURABLE.contains(name))
        .collect();
    let configured = implemented
        .iter()
        .copied()
        .filter(|name| !policy.disabled_capabilities.contains(*name))
        .collect::<BTreeSet<_>>();
    let unavailable = implemented
        .difference(&configured)
        .copied()
        .map(|name| (name, "disabled_by_configuration"))
        .collect();
    Configuration {
        provider_code: provider.code,
        label: provider.label,
        revision,
        descriptor: Descriptor {
            schema_version: "galaris.harness-capabilities/v1",
            configurable,
            unavailable,
            policy,
            revision,
            verified: implemented.clone(),
            implemented,
            effective: configured.clone(),
            configured,
        },
        pipeline_policy: provider.pipeline(),
    }
}

pub(super) async fn list(
    db: &mut PgConnection,
    host: ExecutionHost,
) -> Result<Vec<Configuration>, Error> {
    let codes = PROVIDERS
        .iter()
        .map(|provider| provider.code)
        .collect::<Vec<_>>();
    let rows = stored_policies(db, &codes, "").await?;
    PROVIDERS
        .iter()
        .map(|provider| {
            let (revision, policy) = effective_policy(provider.code, &rows)?;
            Ok(describe(provider, policy, revision, host))
        })
        .collect()
}

pub(super) async fn save(
    db: &mut PgConnection,
    provider_code: &str,
    update: Update,
    actor_id: i32,
    host: ExecutionHost,
) -> Result<Configuration, Error> {
    let provider = PROVIDERS
        .iter()
        .find(|provider| provider.code == provider_code)
        .ok_or(Error::UnknownProvider)?;
    update.policy.validate()?;
    if update.expected_revision < 0
        || update
            .policy
            .disabled_capabilities
            .iter()
            .any(|name| !provider.allows_restricting(name))
    {
        return Err(Error::InvalidPolicy);
    }
    let own = [provider_code];
    let codes = if EMBEDDED.contains(&provider_code) {
        EMBEDDED
    } else {
        &own
    };
    let rows = stored_policies(&mut *db, codes, "FOR UPDATE").await?;
    let (revision, _) = effective_policy(provider_code, &rows)?;
    if update.expected_revision != revision {
        return Err(Error::Conflict);
    }
    let storage_code = if provider_code == CLAUDE {
        INTERNAL
    } else {
        provider_code
    };
    let mut shared = update.policy.clone();
    if provider_code == CLAUDE {
        shared.disabled_capabilities = stored_policy(rows.get(INTERNAL))?.disabled_capabilities;
    }
    let next_revision = revision.checked_add(1).ok_or(Error::Conflict)?;
    let revision = if !rows.contains_key(storage_code) {
        sqlx::query_scalar::<_, i32>(
            "INSERT INTO public.harness_execution_configurations (id, provider_code, revision, policy, created_by)
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (provider_code) DO NOTHING RETURNING revision",
        )
        .bind(Uuid::new_v4()).bind(storage_code).bind(next_revision).bind(Json(&shared)).bind(actor_id)
        .fetch_optional(&mut *db).await?
    } else {
        sqlx::query_scalar::<_, i32>(
            "UPDATE public.harness_execution_configurations SET revision = revision + 1, policy = $3,
                    updated_by = $4, updated_at = clock_timestamp()
             WHERE provider_code = $1 AND revision = $2 AND deleted_at IS NULL RETURNING revision",
        )
        .bind(storage_code).bind(revision).bind(Json(&shared)).bind(actor_id)
        .fetch_optional(&mut *db).await?
    }.ok_or(Error::Conflict)?;
    if provider_code == CLAUDE {
        let changed = sqlx::query(
            "INSERT INTO public.harness_execution_configurations (id, provider_code, revision, policy, created_by)
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (provider_code) DO UPDATE
             SET revision = EXCLUDED.revision, policy = EXCLUDED.policy,
                 updated_by = EXCLUDED.created_by, updated_at = clock_timestamp()
             WHERE harness_execution_configurations.deleted_at IS NULL",
        )
        .bind(Uuid::new_v4()).bind(CLAUDE).bind(revision).bind(Json(&update.policy)).bind(actor_id)
        .execute(db).await?.rows_affected();
        if changed != 1 {
            return Err(Error::Conflict);
        }
    }
    Ok(describe(provider, update.policy, revision, host))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn storage_reconciles_legacy_limits_without_relaxing_the_api() {
        for (stored, expected) in [
            (json!({"max_parallel_tasks": 3}), Some(3)),
            (json!({"max_parallel_tasks": null}), None),
            (
                json!({"max_parallel_tasks": 3, "max_parallel_work_items": null}),
                None,
            ),
            (json!({"max_parallel_work_items": 5}), Some(5)),
        ] {
            let policy = ExecutionPolicy::from_storage(stored).unwrap();
            assert_eq!(policy.max_parallel_work_items, expected);
            let serialized = serde_json::to_value(policy).unwrap();
            assert_eq!(serialized["max_parallel_work_items"], json!(expected));
            assert!(serialized.get("max_parallel_tasks").is_none());
        }
        assert!(
            serde_json::from_value::<ExecutionPolicy>(json!({"max_parallel_tasks": 3})).is_err()
        );
        assert!(matches!(
            ExecutionPolicy::from_storage(json!({"max_parallel_tasks": 0})),
            Err(Error::InvalidStoredPolicy)
        ));
        assert!(matches!(
            ExecutionPolicy::from_storage(json!({"disabled_capabilities": ["checkpoints"]})),
            Err(Error::InvalidStoredPolicy)
        ));
    }

    #[test]
    fn streaming_support_does_not_enable_remote_resume() {
        let provider = PROVIDERS
            .iter()
            .find(|provider| provider.code == "openai_messages")
            .unwrap();
        let stored =
            ExecutionPolicy::from_storage(json!({"disabled_capabilities": ["resume"]})).unwrap();
        assert!(provider.allows_restricting("resume"));
        assert!(!provider.allows_restricting("voice_calling"));
        let read = describe(provider, stored, 7, ExecutionHost::Native);
        assert!(
            read.descriptor
                .policy
                .disabled_capabilities
                .contains("resume")
        );
        assert_eq!(read.descriptor.effective, BTreeSet::from(["execute","streaming"]));
        assert_eq!(
            read.pipeline_policy.execution_efforts,
            vec![Effort::Standard]
        );
    }

    #[test]
    fn driver_catalogue_keeps_executor_order_without_provider_aliases() {
        let drivers = describe_drivers(Readiness {
            configured: true,
            reason: None,
        });
        assert_eq!(
            drivers.iter().map(|driver| driver.name).collect::<Vec<_>>(),
            ["internal", "claude_embedded", "openai_messages"],
        );
        let native = &drivers[0];
        assert!(native.enabled && native.configured && native.ready && native.available);
        assert!(native.supports_streaming && native.supports_cancellation);
        assert_eq!(native.transport, "embedded");
        assert_eq!(native.execution_efforts, ["high", "standard"]);
        assert!(native.default_for_creation);
        let claude = &drivers[1];
        assert!(!claude.default_for_creation && claude.available);
        assert!(drivers[2].available && drivers[2].ready);
        assert!(drivers[2].supports_streaming && drivers[2].supports_cancellation);
        assert!(drivers.iter().all(|driver| !driver.manages_runtime));
    }

    #[test]
    fn an_unready_claude_is_unavailable_without_changing_the_default() {
        let reason = Some("The embedded Claude runtime is unavailable.");
        for configured in [false, true] {
            let drivers = describe_drivers(Readiness { configured, reason });
            let claude = &drivers[1];
            assert!(drivers[0].available && drivers[0].default_for_creation);
            assert!(!claude.default_for_creation && claude.enabled);
            assert!(!claude.ready && !claude.available);
            assert_eq!(claude.configured, configured);
            assert_eq!(claude.reason, reason);
        }
    }
}
