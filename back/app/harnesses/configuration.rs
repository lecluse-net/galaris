//! Revisioned execution policies shared by settings and execution admission.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Transaction, types::Json};
use uuid::Uuid;

use crate::{
    app::{
        agent::{DEFAULT_CREATION_DRIVER, preparation::DriverInfo},
        dispatch::{Effort, RoutingCapabilities},
    },
    core::{http::AppState, store::Store},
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
    let rows = sqlx::query_as::<_, (String, i32, Value)>(sqlx::AssertSqlSafe(format!(
        "SELECT provider_code, revision, policy FROM public.harness_execution_configurations
         WHERE provider_code = ANY($1) AND deleted_at IS NULL ORDER BY provider_code {lock}",
    )))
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
    let Some(provider) = PROVIDERS.iter().find(|p| p.driver == driver) else {
        return Ok(BTreeSet::new());
    };
    let policy = load_for_execution(tx, provider.code).await?;
    Ok(enabled_capabilities(provider, &policy))
}

fn enabled_capabilities(
    provider: &Provider,
    policy: &ExecutionPolicy,
) -> BTreeSet<&'static str> {
    let mut enabled = provider.implemented();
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
    let enabled = enabled_capabilities(provider, &policy);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DriverPolicy {
    pub use_planner: bool,
    pub supports_high_effort: bool,
    pub uses_llm_calls: bool,
}

impl From<DriverPolicy> for RoutingCapabilities {
    fn from(policy: DriverPolicy) -> Self {
        Self {
            use_planner: policy.use_planner,
            supports_high_effort: policy.supports_high_effort,
            uses_llm_calls: policy.uses_llm_calls,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct UnknownDriver;

impl DriverPolicy {
    const EMBEDDED: Self = Self {
        use_planner: true,
        supports_high_effort: true,
        uses_llm_calls: true,
    };

    /// Only a missing historical code defaults to the internal driver.
    /// Recognition is independent of runtime availability.
    pub(crate) fn for_driver(code: Option<&str>) -> Result<Self, UnknownDriver> {
        let code = code.unwrap_or("internal").trim();
        PROVIDERS.iter()
            .find(|provider| provider.driver.eq_ignore_ascii_case(code))
            .map(|provider| provider.policy)
            .ok_or(UnknownDriver)
    }
}

pub(super) struct Provider {
    policy: DriverPolicy,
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
        policy: DriverPolicy::EMBEDDED,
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
        policy: DriverPolicy::EMBEDDED,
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
        policy: DriverPolicy {
            use_planner: false,
            supports_high_effort: false,
            uses_llm_calls: false,
        },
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
    pub(super) fn implemented(&self) -> BTreeSet<&'static str> {
        self.capabilities.iter().copied().collect()
    }

    fn allows_restricting(&self, name: &str) -> bool {
        self.capabilities.contains(&name) || self.stored_controls.contains(&name)
    }

    fn pipeline(&self) -> PipelinePolicy {
        let policy = self.policy;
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

pub(crate) static RUNTIME_UNAVAILABILITY: std::sync::OnceLock<fn(bool) -> Option<&'static str>> =
    std::sync::OnceLock::new();

pub(super) fn execution_drivers(configured: bool) -> Vec<DriverInfo> {
    #[cfg(test)]
    crate::bind_domain_adapters();
    let runtime_unavailability = RUNTIME_UNAVAILABILITY.get().expect("Harness readiness binding");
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
) -> Configuration {
    let implemented = provider.implemented();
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

// A settings page may reuse the three validated policies. Admission and
// editing still lock the exact revisions in their respective transactions.
type Policies = Vec<(i32, ExecutionPolicy)>;
static POLICIES: Store<(), Policies> = Store::new(
    &["harness_execution_configurations"],
    1,
    64 * 1024,
    |_, rows| {
        if rows.len() != PROVIDERS.len() {
            return usize::MAX;
        }
        let bytes = size_of::<Policies>().saturating_add(
            rows.capacity().saturating_mul(size_of::<(i32, ExecutionPolicy)>()),
        );
        // Charge a full B-tree node per validated capability, even when shared.
        rows.iter().fold(bytes, |bytes, (_, policy)| {
            policy.disabled_capabilities.iter().fold(bytes, |n, name| {
                n.saturating_add(1024).saturating_add(name.capacity())
            })
        })
    },
);

async fn load_policies(pool: &PgPool) -> Result<Policies, Error> {
    let codes = PROVIDERS
        .iter()
        .map(|provider| provider.code)
        .collect::<Vec<_>>();
    let rows = stored_policies(&mut *pool.acquire().await?, &codes, "").await?;
    PROVIDERS
        .iter()
        .map(|provider| effective_policy(provider.code, &rows))
        .collect()
}

pub(super) async fn list(pool: &PgPool) -> Result<Vec<Configuration>, Error> {
    let rows = POLICIES.get_or_try_init(pool, (), || load_policies(pool)).await?;
    Ok(PROVIDERS.iter().zip(rows.iter())
        .map(|(provider, (revision, policy))| describe(provider, policy.clone(), *revision))
        .collect())
}

pub(super) async fn save(
    db: &mut PgConnection,
    provider_code: &str,
    update: Update,
    actor_id: i32,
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
    Ok(describe(provider, update.policy, revision))
}

#[cfg(test)]
#[path = "tests/configuration/mod.rs"]
mod tests;
