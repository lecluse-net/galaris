//! One decision for one external capability, exact token, account, definition and
//! arguments. Approval does not trigger a call. Its holder must resume and
//! perform discovery again before crossing the dispatch fence.
use super::*;
use crate::{app::services::team_directory::approval as ledger, core::user::Actor};
use serde::{Deserialize, Serialize};

pub(super) enum Decision {
    Pending(Uuid),
    Dispatch(Uuid),
    Replay(Value),
    Closed(Uuid),
    Invalid,
}

#[derive(Serialize, Deserialize)]
struct Proposal {
    request: Uuid,
    operation: Uuid,
    token: i32,
    definition: Value,
    args: Value,
}

fn signature(key: &Encryption, mut value: Value) -> String {
    value.sort_all_objects();
    hex::encode(key.authenticate(b"galaris-mcp-dispatch/v1:", value.to_string().as_bytes()))
}

pub(super) struct Identity {
    pub(super) operation: String,
    pub(super) fingerprint: String,
    pub(super) configuration: String,
    pub(super) proof: String,
}
impl Identity {
    pub(super) fn new(
        key: &Encryption,
        account: &Account,
        token: i32,
        operation: Uuid,
        definition: &Value,
        args: &Value,
        source: &str,
        mode: &str,
    ) -> Self {
        Self::for_context(key, account, &format!("principal:{token}"), operation, definition, args, source, mode)
    }

    pub(super) fn for_context(
        key: &Encryption, account: &Account, context: &str, operation: Uuid,
        definition: &Value, args: &Value, source: &str, mode: &str,
    ) -> Self {
        let operation = signature(key, json!(["operation", account.agent, context, operation]));
        let fingerprint = signature(key, json!(["arguments", args]));
        let configuration = signature(
            key,
            json!([
                "configuration",
                account.kind,
                account.identity,
                definition,
                source,
                account.service,
                account.connection,
                account.manager,
                account.version,
                mode
            ]),
        );
        let proof = signature(
            key,
            json!(["receipt", operation, fingerprint, configuration]),
        );
        Self {
            operation,
            fingerprint,
            configuration,
            proof,
        }
    }
    pub(super) fn unpack(&self, key: &Encryption, receipt: &str) -> Option<Value> {
        let data: Value = serde_json::from_str(&key.decrypt(receipt).ok()?).ok()?;
        (data["proof"] == self.proof && data["response"].is_object())
            .then(|| data["response"].clone())
    }
}

#[derive(sqlx::FromRow)]
struct Stored {
    id: Uuid,
    agent_id: i32,
    connection_id: i32,
    service_id: i32,
    approver_user_id: i32,
    policy_version: i32,
    capability_name: String,
    capability_kind: String,
    policy_name: Option<String>,
    context_key: String,
    mode: String,
    policy_source: String,
    operation_key: String,
    configuration_fingerprint: String,
    pub(super) fingerprint: String,
    encrypted_arguments: Option<String>,
    encrypted_receipt: Option<String>,
    status: String,
    human: bool,
    current: bool,
}

impl Stored {
    fn matches(
        &self,
        id: &Identity,
        account: &Account,
        token: i32,
        local: &str,
        source: &str,
    ) -> bool {
        self.agent_id == account.agent
            && self.connection_id == account.connection
            && self.service_id == account.service
            && self.approver_user_id == account.manager
            && self.policy_version == account.version
            && self.capability_name == local
            && self.capability_kind == account.kind.as_str()
            && self.context_key == format!("principal:{token}")
            && self.policy_source == source
            && self.operation_key == id.operation
            && self.configuration_fingerprint == id.configuration
            && self.fingerprint == id.fingerprint
    }
}
async fn stored(
    tx: &mut Tx<'_>,
    request: Option<Uuid>,
    op: Option<&str>,
) -> Result<Option<Stored>, sqlx::Error> {
    sqlx::query_as("SELECT id,agent_id,connection_id,service_id,approver_user_id,policy_version,capability_name,capability_kind,policy_name,
        context_key,mode,policy_source,operation_key,configuration_fingerprint,fingerprint,encrypted_arguments,encrypted_receipt,
        status,(decision_source IS NOT DISTINCT FROM 'human' AND decided_at IS NOT NULL) AS human,
        (expires_at IS NULL OR expires_at>clock_timestamp()) AS current FROM public.service_action_authorizations
        WHERE ($1::uuid IS NULL OR id=$1) AND ($2::text IS NULL OR operation_key=$2) AND dispatch_expected
        AND source='mcp' AND runtime='internal' AND capability_kind IN ('tool','resource','prompt')
        AND (mode='ask' OR (mode='enabled' AND policy_source='connection' AND decision_source='human' AND decided_at IS NOT NULL))
        AND connection_id IS NOT NULL AND service_id IS NOT NULL AND runtime_grant_id IS NULL
        AND runtime_grant_ref IS NULL AND runtime_permission_id IS NULL FOR UPDATE")
        .bind(request).bind(op).fetch_optional(&mut **tx).await
}

pub(super) async fn reserve(
    tx: &mut Tx<'_>,
    key: &Encryption,
    account: &Account,
    token: i32,
    operation: Uuid,
    resume: Option<Uuid>,
    local: &str,
    source: &str,
    definition: &Value,
    args: &Value,
    id: &Identity,
) -> Result<Decision, sqlx::Error> {
    let template = definition["uriTemplate"]
        .as_str()
        .and_then(|n| account.local(n));
    if let Some(row) = stored(tx, resume, Some(&id.operation)).await? {
        if template != row.policy_name || !row.matches(id, account, token, local, source) {
            return Ok(Decision::Invalid);
        }
        return match row.status.as_str() {
            "completed" if row.human => Ok(row
                .encrypted_receipt
                .as_deref()
                .and_then(|v| id.unpack(key, v))
                .map_or(Decision::Invalid, Decision::Replay)),
            "pending" if row.current && !row.human => Ok(Decision::Pending(row.id)),
            "approved" if row.current && row.human => {
                let claims=sqlx::query("UPDATE public.service_action_authorizations SET status='outcome_unknown',
                    claimed_at=clock_timestamp(),dispatch_claimed_at=clock_timestamp(),authority_checked_at=clock_timestamp(),
                    encrypted_arguments=NULL,wake_due_at=NULL,notification_due_at=NULL
                    WHERE id=$1 AND status='approved' AND dispatch_claimed_at IS NULL AND claimed_at IS NULL
                    AND (expires_at IS NULL OR expires_at>clock_timestamp())").bind(row.id).execute(&mut **tx).await?;
                Ok(if claims.rows_affected() == 1 {
                    Decision::Dispatch(row.id)
                } else {
                    Decision::Closed(row.id)
                })
            }
            _ => Ok(Decision::Closed(row.id)),
        };
    }
    if resume.is_some() {
        return Ok(Decision::Invalid);
    }
    let context = format!("principal:{token}");
    let duplicate = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.service_action_authorizations WHERE
        agent_id=$1 AND context_key=$2 AND service_id=$3 AND connection_id=$4 AND capability_name=$5
        AND fingerprint=$6 AND configuration_fingerprint=$7 AND source='mcp' AND runtime='internal'
        AND capability_kind=$8 AND mode='ask' AND status='denied' AND decision_source='human'
        AND decided_at>clock_timestamp()-interval '24 hours' LIMIT 1",
    )
    .bind(account.agent)
    .bind(&context)
    .bind(account.service)
    .bind(account.connection)
    .bind(local)
    .bind(&id.fingerprint)
    .bind(&id.configuration)
    .bind(account.kind.as_str())
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(id) = duplicate {
        return Ok(Decision::Closed(id));
    }
    let room=sqlx::query_scalar::<_,bool>("SELECT count(*) FILTER(WHERE agent_id=$1)<50 AND count(*) FILTER(WHERE approver_user_id=$2)<200
        FROM public.service_action_authorizations WHERE status IN ('pending','approved','executing','outcome_unknown') AND (agent_id=$1 OR approver_user_id=$2)")
        .bind(account.agent).bind(account.manager).fetch_one(&mut **tx).await?;
    if !room {
        return Ok(Decision::Invalid);
    }
    let request = Uuid::new_v4();
    let sealed = serde_json::to_string(&Proposal {
        request,
        operation,
        token,
        definition: definition.clone(),
        args: args.clone(),
    })
    .map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    if sealed.len() > 1024 * 1024 {
        return Ok(Decision::Invalid);
    }
    let inserted=sqlx::query("INSERT INTO public.service_action_authorizations
        (id,operation_key,agent_id,approver_user_id,service_id,connection_id,source,capability_kind,capability_name,
        runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,policy_version,preview,
        dispatch_expected,encrypted_arguments,notification_due_at,policy_name)
        VALUES ($1,$2,$3,$4,$5,$6,'mcp',$15,$7,'internal',$8,$9,$10,$11,'ask','pending',$12,$13,true,$14,clock_timestamp(),$16)
        ON CONFLICT(operation_key) DO NOTHING")
        .bind(request).bind(&id.operation).bind(account.agent).bind(account.manager).bind(account.service).bind(account.connection)
        .bind(local).bind(&context).bind(&id.fingerprint).bind(&id.configuration).bind(source).bind(account.version)
        .bind(account.qualify(local)).bind(key.encrypt(&sealed)).bind(account.kind.as_str()).bind(template).execute(&mut **tx).await?;
    Ok(if inserted.rows_affected() == 1 {
        crate::app::services::authorization_read::notifications::requested(tx).await?;
        Decision::Pending(request)
    } else {
        Decision::Invalid
    })
}

pub(crate) struct Review {
    pub(crate) title: String,
    pub(crate) preview: String,
    request: Uuid,
    owner: i32,
    external: Option<ExternalPolicy>,
}

struct ExternalPolicy {
    service: i32,
    connection: i32,
    kind: Kind,
    name: String,
    enabled_configuration: String,
}

pub(crate) async fn review(
    db: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    request: Uuid,
) -> Result<Option<Review>, InferenceError> {
    ledger::lock_approval_owner(db, agent).await?;
    let kind=sqlx::query_scalar::<_,String>("SELECT capability_kind FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2 AND dispatch_expected").bind(request).bind(agent).fetch_optional(&mut **db).await.map_err(|_|InferenceError::Storage)?;
    let kind = match kind.as_deref() {
        Some("resource") => Kind::Resource,
        Some("prompt") => Kind::Prompt,
        Some("tool") => Kind::Tool,
        _ => return Ok(None),
    };
    let live = accounts(db, agent, key, kind)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let Some(row) = stored(db, Some(request), None)
        .await
        .map_err(|_| InferenceError::Storage)?
    else {
        return Ok(None);
    };
    if !row.current || !matches!(row.status.as_str(), "pending" | "approved") {
        return Ok(None);
    }
    let Some(proposal) = row
        .encrypted_arguments
        .as_ref()
        .and_then(|v| key.decrypt(v).ok())
        .and_then(|s| serde_json::from_str::<Proposal>(&s).ok())
    else {
        return Ok(None);
    };
    let token = crate::app::mcp::lock_visible_token(db, agent, proposal.token)
        .await
        .map_err(|_| InferenceError::Storage)?;
    if token.is_none() || proposal.request != request {
        return Ok(None);
    }
    let Some(account) = live.iter().find(|a| a.connection == row.connection_id) else {
        return Ok(None);
    };
    if !account.current() {
        return Ok(None);
    }
    let name = account.qualify(&row.capability_name);
    if proposal.definition[protocol::field(kind)] != name || !unique(&live, &name) {
        return Ok(None);
    }
    let template = proposal.definition["uriTemplate"]
        .as_str()
        .and_then(|n| account.local(n));
    if template != row.policy_name
        || template
            .as_deref()
            .is_some_and(|pattern| !protocol::matches(pattern, &row.capability_name))
    {
        return Ok(None);
    }
    let Some((source, ask)) = account.policy(&row.capability_name, template.as_deref()) else {
        return Ok(None);
    };
    if (row.mode == "ask") != ask || (!ask && row.status != "approved") {
        return Ok(None);
    }
    let identity = |source, mode| Identity::new(
        key,
        account,
        proposal.token,
        proposal.operation,
        &proposal.definition,
        &proposal.args,
        source,
        mode,
    );
    let id = identity(source, &row.mode);
    if !row.matches(&id, account, proposal.token, &row.capability_name, source) {
        return Ok(None);
    }
    let fields = proposal
        .args
        .as_object()
        .map(|m| {
            m.keys()
                .filter(|n| valid_field(n))
                .take(15)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    Ok(Some(Review {
        title: name.clone(),
        preview: format!(
            "{} · #{} · {}({fields})",
            account.code, account.connection, name
        ),
        request,
        owner: row.approver_user_id,
        external: Some(ExternalPolicy {
            service: account.service,
            connection: account.connection,
            kind,
            name: row.capability_name,
            enabled_configuration: identity("connection", "enabled").configuration,
        }),
    }))
}

fn valid_field(name: &str) -> bool {
    name.len() <= 50 && super::valid(name)
}

impl Review {
    pub(in crate::app::services) fn runtime(
        request: Uuid,
        owner: i32,
        title: String,
        fields: String,
    ) -> Self {
        Self {
            request,
            owner,
            preview: format!("{title} · {fields}"),
            title,
            external: None,
        }
    }

    /// Keep a continuation bound to the exact reviewed definition and
    /// account after changing the local policy. For a template this grants
    /// only the reviewed URI. It never writes a rule for the whole template.
    pub(in crate::app::services) async fn remember(
        mut self,
        tx: &mut Tx<'_>,
        actor: &Actor,
        approved: bool,
    ) -> Result<bool, InferenceError> {
        use capabilities::{Capability, Level, State};
        let policy = self.external.take().ok_or(InferenceError::Forbidden)?;
        let request = self.request;
        if !self.decide(tx, actor, Some(approved)).await? {
            return Ok(false);
        }
        let capability = Capability {
            kind: policy.kind,
            name: &policy.name,
            default: State::Enabled,
            native: false,
        };
        let state = if approved {
            State::Enabled
        } else {
            State::Disabled
        };
        capabilities::write(
            tx,
            policy.connection,
            policy.service,
            capability,
            Level::Connection,
            state,
        )
        .await
        .map_err(|error| match error {
            capabilities::Error::Storage(_) => InferenceError::Storage,
            _ => InferenceError::Forbidden,
        })?;
        let changed = sqlx::query(
            "UPDATE public.service_action_authorizations SET policy_source='connection',
                 mode=CASE WHEN $2 THEN 'enabled' ELSE 'disabled' END,
                 configuration_fingerprint=CASE WHEN $2 THEN $3 ELSE configuration_fingerprint END
             WHERE id=$1 AND decision_source='human' AND mode='ask' AND dispatch_expected
                 AND status=CASE WHEN $2 THEN 'approved' ELSE 'denied' END",
        )
        .bind(request)
        .bind(approved)
        .bind(policy.enabled_configuration)
        .execute(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?;
        if changed.rows_affected() != 1 {
            return Err(InferenceError::Forbidden);
        }
        Ok(true)
    }

    pub(crate) async fn decide(
        self,
        tx: &mut Tx<'_>,
        actor: &Actor,
        answer: Option<bool>,
    ) -> Result<bool, InferenceError> {
        if !actor.web_session || answer.is_some() && actor.user.id != self.owner {
            return Err(InferenceError::Forbidden);
        }
        let role = actor.role_id.ok_or(InferenceError::Forbidden)?;
        let privilege = if answer.is_none() {
            "PERMISSION_REVOKE"
        } else {
            "PERMISSION_DECIDE"
        };
        if !ledger::lock_human_privilege(tx, actor, role, privilege).await?
            || actor.user.id != self.owner
                && !crate::core::authorize::lock_any(tx, actor.user.id, Some(role), &["AGENT_MANAGE_ALL"])
                    .await.map_err(|_| InferenceError::Storage)?
        {
            return Err(InferenceError::Forbidden);
        }
        let rows=if let Some(approve)=answer{
            sqlx::query("UPDATE public.service_action_authorizations SET status=CASE WHEN $2 THEN 'approved' ELSE 'denied' END,
                decision_source='human',decided_at=clock_timestamp(),notification_due_at=NULL,
                encrypted_arguments=CASE WHEN $2 THEN encrypted_arguments ELSE NULL END,
                finished_at=CASE WHEN $2 THEN NULL ELSE clock_timestamp() END
                WHERE id=$1 AND status='pending' AND claimed_at IS NULL AND dispatch_claimed_at IS NULL
                AND decision_source IS NULL AND (expires_at IS NULL OR expires_at>clock_timestamp())")
                .bind(self.request).bind(approve).execute(&mut **tx).await
        }else{
            sqlx::query("UPDATE public.service_action_authorizations SET status='invalidated',encrypted_arguments=NULL,notification_due_at=NULL,
                cancelled_at=statement_timestamp(),finished_at=statement_timestamp(),cancelled_by_user_id=$2
                WHERE id=$1 AND status IN ('pending','approved') AND dispatch_claimed_at IS NULL AND claimed_at IS NULL")
                .bind(self.request).bind(actor.user.id).execute(&mut **tx).await
        }.map_err(|_|InferenceError::Storage)?;
        Ok(rows.rows_affected() == 1)
    }
}
