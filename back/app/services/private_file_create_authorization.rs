//! One-shot Services authorization for a native PLAN's private Data inventory.
//!
//! The caller owns the locked Task/attempt and supplies the exact normalized
//! file_create arguments. A pending question and its private attempt marker
//! must commit together. Claim, resource creation and receipt must commit
//! together as well: never commit an executing permit before the local write.

use std::fmt::Write;

use galaris_database::{
    query, query_scalar, Acquire, Error, PgConnection, Postgres, Row, Transaction,
};
use galaris_params::ParameterEncryption;
use galaris_task::{
    deferred_authority::{self, Authority},
    recent_read::uuid,
};
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::function_policy::{self, Account, State};

type Tx<'a> = Transaction<'a, Postgres>;
const MAX_SNAPSHOT: usize = 1024 * 1024;
const PREVIEW: &str = "file_create\nmcp/tool: file_create\n{\"path\":\"data://\"}";

// Only the discovery attempt can establish this cohort. Do not select or
// answer historical host actions merely because they share the capability.
const SCOPE: &str = "
    FROM public.service_action_authorizations a
    JOIN public.tasks t ON a.context_key = 'task:' || t.id::text AND t.agent_id = a.agent_id
    JOIN public.agents g ON g.id = a.agent_id
    WHERE a.source = 'mcp' AND a.capability_kind = 'tool' AND a.capability_name = 'file_create'
      AND a.runtime = 'internal' AND a.mode = 'ask'
      AND EXISTS (
          SELECT FROM public.task_attempts p WHERE p.task_id = t.id
            AND p.data->>'native_inventory_authorization' = a.id::text
      )";

/// Compose the existing private inventory review branch into a paginated
/// multi-owner view without reimplementing its admission predicate.
pub fn review_scope_sql() -> &'static str {
    SCOPE
}

pub fn review_projection_sql() -> &'static str {
    PROJECTION
}

fn violation(reason: &str) -> Error {
    Error::Protocol(reason.into())
}

fn canonical(value: &Value) -> Result<String, Error> {
    fn ordered(value: &Value) -> Value {
        match value {
            Value::Object(object) => {
                let mut keys = object.keys().collect::<Vec<_>>();
                keys.sort_unstable();
                Value::Object(
                    keys.into_iter()
                        .map(|key| (key.clone(), ordered(&object[key])))
                        .collect(),
                )
            }
            Value::Array(values) => Value::Array(values.iter().map(ordered).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string(&ordered(value)).map_err(|_| violation("Invalid Service action snapshot"))
}

/// The legacy action HMAC uses the UTF-8 master key, not the derived Fernet key.
pub struct FingerprintKey(hmac::Key);

impl FingerprintKey {
    pub fn from_master(master: &str) -> Option<Self> {
        (!master.is_empty()).then(|| Self(hmac::Key::new(hmac::HMAC_SHA256, master.as_bytes())))
    }

    pub fn fingerprint_json(&self, value: &Value) -> Result<String, Error> {
        Ok(self.digest(&canonical(value)?))
    }

    fn digest(&self, canonical: &str) -> String {
        let mut signer = hmac::Context::with_key(&self.0);
        signer.update(b"galaris-action-v1:");
        signer.update(canonical.as_bytes());
        signer
            .sign()
            .as_ref()
            .iter()
            .fold(String::with_capacity(64), |mut encoded, byte| {
                write!(&mut encoded, "{byte:02x}").expect("String writes cannot fail");
                encoded
            })
    }
}

/// Exact bytes and scope admitted by the PLAN discovery owner under its lease.
pub struct FileCreate<'a> {
    pub agent: i32,
    pub service: i32,
    pub connection: i32,
    pub task: &'a str,
    pub operation: &'a str,
    pub name: &'a str,
    pub content: &'a str,
    pub context_snapshot: &'a Value,
    pub expected_request: Option<&'a str>,
}

/// A claim belongs to the transaction holding the exact approved row. It is
/// deliberately opaque to the task and HTTP adapter.
pub struct Claim {
    id: String,
    key: String,
    size: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub uri: String,
    pub operation: String,
    pub state: String,
    pub revision: u32,
    pub size: usize,
}

impl Receipt {
    pub fn created(uri: String, size: usize) -> Self {
        Self {
            uri,
            operation: "create".into(),
            state: "created".into(),
            revision: 1,
            size,
        }
    }

    fn matches(&self, size: usize) -> bool {
        self.size == size
            && self.operation == "create"
            && self.state == "created"
            && self.revision == 1
            && self
                .uri
                .strip_prefix("data://")
                .is_some_and(|id| uuid(id).as_deref() == Some(id))
    }
}

pub enum Admission {
    Pending(String),
    Permit(Claim),
    Completed(Receipt),
    Closed(&'static str),
    Busy,
}

pub enum Observation {
    Pending,
    Approved,
    Closed(&'static str),
}

fn closed(status: &str) -> &'static str {
    match status {
        "denied" => "denied",
        "expired" => "expired",
        "completed" => "completed",
        "executing" | "outcome_unknown" => "outcome_unknown",
        "failed" => "failed",
        _ => "invalidated",
    }
}

async fn invalidate(tx: &mut Tx<'_>, id: &str, state: &str) -> Result<(), Error> {
    query(
        "UPDATE public.service_action_authorizations SET status=$2, encrypted_arguments=NULL,
            notification_due_at=NULL, finished_at=clock_timestamp(), wake_due_at=clock_timestamp()
            WHERE id=$1::text::uuid AND status IN ('pending','approved')",
    )
    .bind(id)
    .bind(state)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

// Quotas serialize with historical admission which locks the same manager row.
// Do not block acquiring an exclusive row lock while holding the Task's locks.
async fn lock_active_manager(tx: &mut Tx<'_>, manager: i32) -> Result<Option<bool>, Error> {
    let mut attempt = (&mut **tx).begin().await?;
    let locked = query_scalar::<_, bool>(
        "SELECT is_active FROM public.users WHERE id=$1 FOR NO KEY UPDATE NOWAIT",
    )
    .bind(manager)
    .fetch_optional(&mut *attempt)
    .await;
    match locked {
        Ok(active) => {
            attempt.commit().await?;
            Ok(Some(active == Some(true)))
        }
        Err(error)
            if error
                .as_database_error()
                .and_then(|value| value.code())
                .as_deref()
                == Some("55P03") =>
        {
            attempt.rollback().await?;
            Ok(None)
        }
        Err(error) => {
            attempt.rollback().await?;
            Err(error)
        }
    }
}

async fn account_snapshot(tx: &mut Tx<'_>, input: &FileCreate<'_>) -> Result<Option<Value>, Error> {
    let value = query_scalar(
        "SELECT jsonb_build_object(
             'schema',s.connection_schema, 'global_params',s.global_params, 'can_disable',s.can_disable,
             'params',coalesce((SELECT jsonb_object_agg(p.param_name,p.param_value)
                  FROM public.connection_params p WHERE p.connection_id=c.id),'{}'::jsonb),
             'oauth',EXISTS(SELECT FROM public.connection_oauth o WHERE o.connection_id=c.id AND o.grant IS NOT NULL)
         ) FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 AND c.agent_id=$2 AND c.service_id=$3 AND c.active AND s.code='file_sharing'
           AND nullif(s.mcp_config,'null'::jsonb) IS NULL AND nullif(s.rest_config,'null'::jsonb) IS NULL
           AND nullif(s.file_share_config,'null'::jsonb) IS NULL AND nullif(s.messenger_config,'null'::jsonb) IS NULL
           AND nullif(s.mail_config,'null'::jsonb) IS NULL AND nullif(s.calendar_config,'null'::jsonb) IS NULL
           AND nullif(s.listener_config,'null'::jsonb) IS NULL
           AND NOT EXISTS (SELECT FROM public.connections other
               WHERE other.agent_id=c.agent_id AND other.service_id=c.service_id AND other.active AND other.id<>c.id)
         FOR SHARE OF c,s",
    ).bind(input.connection).bind(input.agent).bind(input.service)
        .fetch_optional(&mut **tx).await?;
    Ok(value)
}

/// Deposit, observe, or consume exactly the one planned native Ask. Only a
/// current human approval may return a Permit. Denial/expiry never dispatch.
pub async fn begin(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    hmac: &FingerprintKey,
    input: FileCreate<'_>,
) -> Result<Admission, Error> {
    if uuid(input.task).as_deref() != Some(input.task)
        || uuid(input.operation).as_deref() != Some(input.operation)
        || input
            .expected_request
            .is_some_and(|id| uuid(id).as_deref() != Some(id))
        || input.name.is_empty()
        || input.name.chars().count() > 500
        || input.name.contains('\0')
        || input.content.is_empty()
        || input.content.len() > MAX_SNAPSHOT
    {
        return Ok(Admission::Closed("invalidated"));
    }
    if let Some(id) = input.expected_request {
        let linked = query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.task_attempts WHERE task_id=$1::text::uuid
             AND data->>'native_inventory_authorization'=$2)",
        )
        .bind(input.task)
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
        if !linked {
            return Ok(Admission::Closed("invalidated"));
        }
    }
    let context = format!("task:{}", input.task);
    let key = hmac.digest(&canonical(&json!([
        input.agent,
        "internal",
        context,
        input.operation,
        "mcp",
        "tool",
        "file_create",
        input.connection,
    ]))?);
    let arguments = canonical(&json!({
        "path": "data://", "encoding": "utf-8", "name": input.name, "content": input.content,
    }))?;
    if arguments.len() > MAX_SNAPSHOT {
        return Ok(Admission::Closed("invalidated"));
    }
    let fingerprint = hmac.digest(&arguments);
    let Some(policy) = query(
        "SELECT user_id,authorization_version FROM public.agents
        WHERE id=$1 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(input.agent)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Admission::Closed("invalidated"));
    };
    let manager: i32 = policy.try_get("user_id")?;
    let version: i32 = policy.try_get("authorization_version")?;
    let Some(active) = lock_active_manager(tx, manager).await? else {
        return Ok(Admission::Busy);
    };
    if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(147,$1)")
        .bind(input.service)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(Admission::Busy);
    }
    let scope =
        deferred_authority::verify(tx, input.task, input.agent, input.context_snapshot).await?;
    if matches!(scope, Authority::Suspended) {
        return Ok(Admission::Busy);
    }
    let configured = account_snapshot(tx, &input).await?;
    let Some(decision) = function_policy::committed(
        tx,
        Account {
            agent: input.agent,
            service: input.service,
            connection: input.connection,
        },
        "file_create",
        "tool",
        State::Ask,
    )
    .await?
    .filter(|decision| decision.state == State::Ask)
    .filter(|_| active && configured.is_some() && matches!(scope, Authority::Current)) else {
        if let Some(id) = input.expected_request {
            // Do not change a request for a different operation, even under a
            // contradictory attempt marker.
            if query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM public.service_action_authorizations
                WHERE id=$1::text::uuid AND operation_key=$2)",
            )
            .bind(id)
            .bind(&key)
            .fetch_one(&mut **tx)
            .await?
            {
                invalidate(tx, id, "invalidated").await?;
            }
        }
        return Ok(Admission::Closed("invalidated"));
    };
    let origin = decision.source.label();
    let configuration = hmac.digest(&canonical(&json!({
        "profile": "native-plan-inventory-approval/v1", "account": configured, "service_id": input.service,
        "context_snapshot": input.context_snapshot, "runtime_grant": null,
    }))?);
    let row = query("SELECT id::text,operation_key,status,agent_id,context_key,service_id,connection_id,
            approver_user_id,policy_version,policy_source,mode,source,capability_kind,capability_name,runtime,
            decision_source,fingerprint,configuration_fingerprint,encrypted_receipt,
            expires_at IS NULL OR expires_at>clock_timestamp() AS unexpired
        FROM public.service_action_authorizations
        WHERE ($2::text IS NULL AND operation_key=$1) OR id=$2::text::uuid FOR NO KEY UPDATE")
        .bind(&key).bind(input.expected_request).fetch_optional(&mut **tx).await?;
    if let Some(row) = row {
        let id: String = row.try_get("id")?;
        if row.try_get::<&str, _>("operation_key")? != key
            || row.try_get::<i32, _>("agent_id")? != input.agent
            || row.try_get::<&str, _>("context_key")? != context
            || row.try_get::<Option<i32>, _>("service_id")? != Some(input.service)
            || row.try_get::<Option<i32>, _>("connection_id")? != Some(input.connection)
            || row.try_get::<&str, _>("mode")? != "ask"
            || row.try_get::<&str, _>("source")? != "mcp"
            || row.try_get::<&str, _>("capability_kind")? != "tool"
            || row.try_get::<&str, _>("capability_name")? != "file_create"
            || row.try_get::<&str, _>("runtime")? != "internal"
        {
            return Ok(Admission::Closed("invalidated"));
        }
        let status: &str = row.try_get("status")?;
        let current = row.try_get::<&str, _>("fingerprint")? == fingerprint
            && row.try_get::<&str, _>("configuration_fingerprint")? == configuration
            && row.try_get::<i32, _>("approver_user_id")? == manager
            && row.try_get::<i32, _>("policy_version")? == version
            && row.try_get::<&str, _>("policy_source")? == origin;
        if matches!(status, "pending" | "approved") {
            let invalid = if !row.try_get::<bool, _>("unexpired")? {
                Some("expired")
            } else if !current {
                Some("invalidated")
            } else {
                None
            };
            if let Some(state) = invalid {
                invalidate(tx, &id, state).await?;
                return Ok(Admission::Closed(state));
            }
        }
        let human = row.try_get::<Option<&str>, _>("decision_source")? == Some("human");
        return match status {
            "pending" => Ok(Admission::Pending(id)),
            "approved" if human && input.expected_request.is_some() => {
                let changed = query("UPDATE public.service_action_authorizations
                    SET status='executing',claimed_at=clock_timestamp(),notification_due_at=NULL,wake_due_at=NULL
                    WHERE id=$1::text::uuid AND status='approved' AND decision_source='human'")
                    .bind(&id).execute(&mut **tx).await?.rows_affected();
                if changed != 1 {
                    return Err(violation("Service permit changed during its guarded claim"));
                }
                Ok(Admission::Permit(Claim {
                    id,
                    key,
                    size: input.content.len(),
                }))
            }
            "completed" if human && current && input.expected_request.is_some() => {
                let encoded: Option<&str> = row.try_get("encrypted_receipt")?;
                let receipt = encoded
                    .and_then(|value| encryption.decrypt_credential(value).ok())
                    .and_then(|json| serde_json::from_str::<Receipt>(&json).ok())
                    .filter(|receipt| receipt.matches(input.content.len()));
                Ok(receipt.map_or(Admission::Closed("completed"), Admission::Completed))
            }
            other => Ok(Admission::Closed(closed(other))),
        };
    }
    if input.expected_request.is_some() {
        return Ok(Admission::Closed("invalidated"));
    }
    let refused = query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.service_action_authorizations
        WHERE agent_id=$1 AND context_key=$2 AND capability_name='file_create'
          AND fingerprint=$3 AND configuration_fingerprint=$4 AND policy_version=$5
          AND mode='ask' AND policy_source=$6 AND status='denied'
          AND created_at>clock_timestamp()-interval '24 hours')",
    )
    .bind(input.agent)
    .bind(&context)
    .bind(&fingerprint)
    .bind(&configuration)
    .bind(version)
    .bind(origin)
    .fetch_one(&mut **tx)
    .await?;
    if refused {
        return Ok(Admission::Closed("denied"));
    }
    let quota = query_scalar::<_, bool>("SELECT count(*) FILTER (WHERE agent_id=$1)<50
           AND count(*) FILTER (WHERE approver_user_id=$2)<200
        FROM public.service_action_authorizations
        WHERE (agent_id=$1 OR approver_user_id=$2) AND status IN ('pending','approved','executing','outcome_unknown')")
        .bind(input.agent).bind(manager).fetch_one(&mut **tx).await?;
    if !quota {
        return Ok(Admission::Closed("quota"));
    }
    // The existing one-action contract does not assign a default expires_at.
    // An expiration set by the owner is honored at every read and claim.
    let id = query_scalar("INSERT INTO public.service_action_authorizations
        (id,operation_key,agent_id,approver_user_id,service_id,connection_id,source,capability_kind,
         capability_name,runtime,context_key,fingerprint,configuration_fingerprint,mode,policy_source,
         policy_version,preview,encrypted_arguments,notification_due_at,status)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,'mcp','tool','file_create','internal',$6,$7,$8,'ask',$9,
         $10,$11,$12,clock_timestamp(),'pending') RETURNING id::text")
        .bind(key).bind(input.agent).bind(manager).bind(input.service).bind(input.connection)
        .bind(context).bind(fingerprint).bind(configuration).bind(origin).bind(version).bind(PREVIEW)
        .bind(encryption.fernet().encrypt(arguments.as_bytes())).fetch_one(&mut **tx).await?;
    Ok(Admission::Pending(id))
}

/// Read only the exact marked Task's question. A reported approval is a
/// scheduling hint, not authority to write; begin must consume it under lease.
pub async fn status(
    tx: &mut Tx<'_>,
    id: &str,
    agent: i32,
    task: &str,
) -> Result<Observation, Error> {
    let statement = format!(
        "SELECT a.status,a.decision_source,a.connection_id,a.service_id,a.policy_source,
        (a.expires_at IS NULL OR a.expires_at>clock_timestamp()) AS unexpired,
        g.deleted_at IS NULL AND t.deleted_at IS NULL AND NOT t.cancel_requested AND t.status::text='EXEC'
          AND EXISTS(SELECT FROM public.users u WHERE u.id=a.approver_user_id AND u.is_active)
          AND g.user_id=a.approver_user_id AND g.authorization_version=a.policy_version AS current
        {SCOPE} AND a.id=$1::text::uuid AND a.agent_id=$2 AND t.id=$3::text::uuid"
    );
    let Some(row) = query(&statement)
        .bind(id)
        .bind(agent)
        .bind(task)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(Observation::Closed("invalidated"));
    };
    let status: &str = row.try_get("status")?;
    if matches!(status, "pending" | "approved") {
        if !row.try_get::<bool, _>("unexpired")? {
            return Ok(Observation::Closed("expired"));
        }
        if !row.try_get::<bool, _>("current")? {
            return Ok(Observation::Closed("invalidated"));
        }
        let (Some(service), Some(connection)) = (
            row.try_get::<Option<i32>, _>("service_id")?,
            row.try_get::<Option<i32>, _>("connection_id")?,
        ) else {
            return Ok(Observation::Closed("invalidated"));
        };
        let source: &str = row.try_get("policy_source")?;
        // Observation deliberately takes no Service lock. Once this hint
        // unblocks the task, begin fences and compares the live snapshot again.
        if !function_policy::committed(
            tx,
            Account {
                agent,
                service,
                connection,
            },
            "file_create",
            "tool",
            State::Ask,
        )
        .await?
        .is_some_and(|policy| policy.state == State::Ask && policy.source.label() == source)
        {
            return Ok(Observation::Closed("invalidated"));
        }
    }
    Ok(match status {
        "pending" => Observation::Pending,
        "approved" if row.try_get::<Option<&str>, _>("decision_source")? == Some("human") => {
            Observation::Approved
        }
        state => Observation::Closed(closed(state)),
    })
}

/// Complete the already executing permit in the same transaction as the
/// private Data object and its Task association. A failed or rolled back
/// transaction can never expose a completed authorization or new resource.
pub async fn finish(
    tx: &mut Tx<'_>,
    encryption: &ParameterEncryption,
    claim: Claim,
    receipt: &Receipt,
) -> Result<(), Error> {
    if !receipt.matches(claim.size) {
        return Err(violation("Invalid private file creation receipt"));
    }
    let encoded = serde_json::to_vec(receipt)
        .map_err(|_| violation("Invalid private file creation receipt"))?;
    let changed = query("UPDATE public.service_action_authorizations SET status='completed',
         finished_at=clock_timestamp(),encrypted_arguments=NULL,encrypted_receipt=$3
         WHERE id=$1::text::uuid AND operation_key=$2 AND status='executing' AND decision_source='human'")
        .bind(claim.id).bind(claim.key).bind(encryption.fernet().encrypt(&encoded))
        .execute(&mut **tx).await?.rows_affected();
    if changed != 1 {
        return Err(violation("Private file creation receipt lost its claim"));
    }
    Ok(())
}

const PROJECTION: &str = "jsonb_build_object(
    'id',a.id,'agent_id',a.agent_id,'approver_user_id',a.approver_user_id,'source',a.source,
    'capability_kind',a.capability_kind,'capability_name',a.capability_name,'runtime',a.runtime,
    'status',a.status,'preview',a.preview,'decision_source',a.decision_source,'remembered',false,
    'selected_option_id',CASE WHEN a.decision_source='human' AND a.decided_at IS NOT NULL THEN
      CASE WHEN a.status='denied' THEN 'deny' ELSE 'allow' END END,
    'created_at',a.created_at,'expires_at',a.expires_at,'decided_at',a.decided_at,'claimed_at',a.claimed_at,
    'finished_at',a.finished_at,'notification_failed',a.notification_failed_at IS NOT NULL)";

pub struct ReviewScope {
    pub actor: i32,
    pub global: bool,
    pub may_decide: bool,
}

pub struct ReviewFilter<'a> {
    pub agent: Option<i32>,
    pub status: Option<&'a str>,
    pub query: &'a str,
    pub limit: i64,
    pub offset: i64,
}

/// Lists never select or decrypt the private payload, even for the reviewer.
pub async fn list(
    connection: &mut PgConnection,
    scope: &ReviewScope,
    filter: &ReviewFilter<'_>,
) -> Result<Value, Error> {
    let statement = format!("WITH visible AS (
        SELECT {PROJECTION} AS view,a.id,a.created_at {SCOPE}
          AND ($2 OR g.user_id=$1 OR a.approver_user_id=$1)
          AND ($3::int IS NULL OR a.agent_id=$3)
          AND ($4::text IS NULL OR a.status=$4)
          AND ($4 IS DISTINCT FROM 'pending' OR a.expires_at IS NULL OR a.expires_at>clock_timestamp())
          AND ($5='' OR strpos(lower(a.preview),lower($5))>0 OR strpos(a.capability_name,lower($5))>0)
    ), page AS (SELECT * FROM visible ORDER BY created_at DESC,id DESC LIMIT $6 OFFSET $7)
     SELECT jsonb_build_object('total',(SELECT count(*) FROM visible),
         'items',coalesce(jsonb_agg(view ORDER BY created_at DESC,id DESC),'[]'::jsonb)) FROM page");
    query_scalar(&statement)
        .bind(scope.actor)
        .bind(scope.global)
        .bind(filter.agent)
        .bind(filter.status)
        .bind(filter.query)
        .bind(filter.limit)
        .bind(filter.offset)
        .fetch_one(connection)
        .await
}

pub async fn detail(
    connection: &mut PgConnection,
    scope: &ReviewScope,
    id: &str,
) -> Result<Option<Value>, Error> {
    let statement = format!("SELECT {PROJECTION} || jsonb_build_object(
        'can_remember',false,'can_cancel',($3 OR g.user_id=$2) AND g.deleted_at IS NULL
          AND a.status IN ('pending','approved') AND a.claimed_at IS NULL AND a.encrypted_receipt IS NULL,
        'can_answer',$4 AND a.approver_user_id=$2 AND g.user_id=$2
        AND a.status='pending' AND (a.expires_at IS NULL OR a.expires_at>clock_timestamp())
        AND g.deleted_at IS NULL AND t.deleted_at IS NULL AND NOT t.cancel_requested AND t.status::text='EXEC'
        AND g.authorization_version=a.policy_version) {SCOPE}
        AND a.id=$1::text::uuid AND ($3 OR g.user_id=$2 OR a.approver_user_id=$2)");
    query_scalar(&statement)
        .bind(id)
        .bind(scope.actor)
        .bind(scope.global)
        .bind(scope.may_decide)
        .fetch_optional(connection)
        .await
}

pub enum Answer {
    Accepted,
    NotFound,
    Closed,
}

pub enum Cancellation {
    Cancelled,
    NotFound,
    AgentUnavailable,
    Closed,
}

/// Only current management may withdraw an unconsumed one-time question.
/// The approver's historical attribution alone confers no right to cancel.
/// The HTTP owner has already locked a live PERMISSION_REVOKE grant and a
/// browser credential. Task publication races on this same action row.
pub async fn cancel(tx: &mut Tx<'_>, scope: &ReviewScope, id: &str) -> Result<Cancellation, Error> {
    let management = format!(
        "SELECT g.deleted_at IS NULL {SCOPE}
        AND a.id=$1::text::uuid AND ($3 OR g.user_id=$2) FOR SHARE OF g"
    );
    match query_scalar::<_, bool>(&management)
        .bind(id)
        .bind(scope.actor)
        .bind(scope.global)
        .fetch_optional(&mut **tx)
        .await?
    {
        None => return Ok(Cancellation::NotFound),
        Some(false) => return Ok(Cancellation::AgentUnavailable),
        Some(true) => {}
    }
    // Keep an outstanding or previously approved request as evidence. In
    // particular, do not erase its original decision or any dispatch receipt.
    // The same UPDATE both invalidates the effect and marks the durable wake.
    let update = format!(
        "UPDATE public.service_action_authorizations SET status='invalidated',cancelled_by_user_id=$2,
            cancelled_at=statement_timestamp(),finished_at=statement_timestamp(),wake_due_at=statement_timestamp(),
            encrypted_arguments=NULL,notification_due_at=NULL
         WHERE id=$1::text::uuid AND status IN ('pending','approved')
            AND claimed_at IS NULL AND encrypted_receipt IS NULL
            AND EXISTS (SELECT 1 {SCOPE} AND a.id=$1::text::uuid AND ($3 OR g.user_id=$2))",
    );
    let changed = query(&update)
        .bind(id)
        .bind(scope.actor)
        .bind(scope.global)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    Ok(if changed == 1 {
        Cancellation::Cancelled
    } else {
        Cancellation::Closed
    })
}

/// Decide a visible one-time question after the HTTP composition has locked
/// the browser identity and its real PERMISSION_DECIDE grant. A global viewer
/// cannot consent for another manager. The terminal denial is its own receipt.
pub async fn answer(
    tx: &mut Tx<'_>,
    scope: &ReviewScope,
    id: &str,
    approved: bool,
) -> Result<Answer, Error> {
    if !scope.may_decide {
        return Ok(Answer::Closed);
    }
    let statement = format!(
        "SELECT a.status,a.approver_user_id,g.user_id,
          (a.expires_at IS NULL OR a.expires_at>clock_timestamp()) AS unexpired,
          g.deleted_at IS NULL AND t.deleted_at IS NULL AND NOT t.cancel_requested AND t.status::text='EXEC'
             AND g.authorization_version=a.policy_version AS current
        {SCOPE} AND a.id=$1::text::uuid AND ($3 OR g.user_id=$2 OR a.approver_user_id=$2)
        FOR NO KEY UPDATE OF a FOR SHARE OF g"
    );
    let Some(row) = query(&statement)
        .bind(id)
        .bind(scope.actor)
        .bind(scope.global)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(Answer::NotFound);
    };
    if row.try_get::<&str, _>("status")? != "pending"
        || row.try_get::<i32, _>("approver_user_id")? != scope.actor
        || row.try_get::<i32, _>("user_id")? != scope.actor
    {
        return Ok(Answer::Closed);
    }
    if !row.try_get::<bool, _>("unexpired")? {
        invalidate(tx, id, "expired").await?;
        return Ok(Answer::Closed);
    }
    if !row.try_get::<bool, _>("current")? {
        invalidate(tx, id, "invalidated").await?;
        return Ok(Answer::Closed);
    }
    let changed = query(
        "UPDATE public.service_action_authorizations SET
        status=CASE WHEN $2 THEN 'approved' ELSE 'denied' END,decision_source='human',
        decided_at=clock_timestamp(),wake_due_at=clock_timestamp(),notification_due_at=NULL,
        finished_at=CASE WHEN $2 THEN NULL ELSE clock_timestamp() END,
        encrypted_arguments=CASE WHEN $2 THEN encrypted_arguments ELSE NULL END
        WHERE id=$1::text::uuid AND status='pending'",
    )
    .bind(id)
    .bind(approved)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(violation("Human Service decision lost its row lock"));
    }
    Ok(Answer::Accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_action_hmac_preserves_the_private_arguments_and_operation_tuple() {
        let hmac = FingerprintKey::from_master("synthetic-plan-approval-key").unwrap();
        let arguments = json!({"path":"data://","encoding":"utf-8","name":"Données","content":"Sauvegarder Été 🌍"});
        assert_eq!(
            hmac.digest(&canonical(&arguments).unwrap()),
            "11de2b3618db883dbf6fd10f9b664ff8e8d98c703280d6371d49ebaa042514a9"
        );
        let operation = json!([
            17,
            "internal",
            "task:00000000-0000-0000-0000-000000000001",
            "00000000-0000-0000-0000-000000000002",
            "mcp",
            "tool",
            "file_create",
            35
        ]);
        assert_eq!(
            hmac.digest(&canonical(&operation).unwrap()),
            "0b40f245bdb78d273070a16c411f2a55637e1780790b4c7a173cbdd637a1083f"
        );
    }
}
