//! Verify the server-issued external runtime grant, scoped to a single live
//! assignment, principal and owning context. Keep all locks through dispatch.
use crate::{
    app::{
        services::round_requests as runtime_snapshot, harnesses::configuration,
        orchestration::work::inference::tool_effects,
    },
    core::crypto::Encryption,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use subtle::ConstantTimeEq;
use uuid::Uuid;

#[cfg(test)]
#[path = "tests/support/runtime_grants/journal.rs"]
pub(super) mod journal;

/// A grant may be held while a cancellation waits to revoke it. Never queue
/// behind the owner of the run. Retry SKIP LOCKED with at most 127 ms of
/// scheduled backoff, then deny if the current authority is still unavailable.
pub(crate) const LOCK_RETRY_MS: [u64; 8] = [1, 2, 4, 8, 16, 32, 64, 0];

/// Deep renewals may extend only the exact, still-live grant issued on
/// first dispatch. Preserve the canonical JSON representation while using
/// the grant's indexed UUID for the lookup.
pub(crate) async fn lock_extension(
    db: &mut sqlx::PgConnection,
    grant: &Value,
    agent: i32,
    run: Uuid,
) -> Result<bool, sqlx::Error> {
    let Some(id) = grant.as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
        return Ok(false);
    };
    if grant.as_str() != Some(id.to_string().as_str()) {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.runtime_run_grants WHERE id=$1 AND agent_id=$2
           AND run_key=$3 AND active AND expires_at>clock_timestamp() FOR SHARE)",
    )
    .bind(id)
    .bind(agent)
    .bind(run)
    .fetch_one(db)
    .await
}

pub(super) fn fingerprint(key: &Encryption, mut value: Value) -> Result<String, sqlx::Error> {
    value.sort_all_objects();
    let data = serde_json::to_vec(&value).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
    Ok(hex::encode(key.authenticate(b"galaris-action-v1:", &data)))
}

#[derive(sqlx::FromRow)]
pub(super) struct Grant {
    pub(super) id: Uuid,
    run_key: Uuid,
    pub(super) attempt_key: Option<Uuid>,
    pub(super) target_ref: String,
    pub(super) target_revision: String,
    pub(super) context_key: String,
    pub(super) context_fingerprint: String,
    #[sqlx(flatten)]
    pub(super) assignment: super::runtime_permissions::Assignment,
}

pub(crate) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    credential: &str,
    agent: i32,
    token: i32,
) -> Result<Option<Uuid>, sqlx::Error> {
    Ok(checked_grant(tx, key, credential, agent, token)
        .await?
        .map(|grant| grant.id))
}

/// The bearer and run credential are checked together. No field in a tool
/// request may select or change the owning Work or its human requester.
pub(crate) async fn mcp_context(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    credential: &str,
    agent: i32,
    token: i32,
) -> Result<Option<ManagedContext>, sqlx::Error> {
    let Some(grant) = checked_grant(tx, key, credential, agent, token).await? else {
        return Ok(None);
    };
    let task = if let Some(work) = grant
        .context_key
        .strip_prefix("work:")
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        tool_effects::personal_reader(tx, agent, work)
            .await?
            .map(|requester| (work, requester))
    } else {
        None
    };
    Ok(Some(ManagedContext { task }))
}

pub(crate) struct ManagedContext {
    pub(crate) task: Option<(Uuid, i32)>,
}

/// A billable gateway request requires a live native Work attempt or Deep submission.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct RuntimeGateway {
    grant: Uuid,
    token: i32,
    pub agent: i32,
    pub requester: i32,
    pub run: Uuid,
    #[serde(flatten)]
    pub source: GatewaySource,
    pub model: String,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum GatewaySource {
    Work { work: Uuid, attempt: Uuid },
    Deep { session: Uuid },
}

pub(crate) async fn runtime_gateway(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    credential: &str,
    agent: i32,
    token: i32,
    deep: bool,
) -> Result<Option<RuntimeGateway>, sqlx::Error> {
    let decrypted;
    let credential = if deep {
        let Ok(value) = key.decrypt(credential) else {
            return Ok(None);
        };
        decrypted = value;
        let Some(secret) = decrypted.strip_prefix("deep-inference-v1:") else {
            return Ok(None);
        };
        secret
    } else {
        credential
    };
    let Some(grant) = checked_grant(tx, key, credential, agent, token).await? else {
        return Ok(None);
    };
    if deep != grant.context_key.starts_with("deep:") {
        return Ok(None);
    }
    gateway_binding(tx, grant, agent, token).await
}

impl RuntimeGateway {
    /// Only a binding admitted from both credentials is stored in the
    /// private journal. Re-read all grants and domain locks before spending.
    pub(crate) async fn valid(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
    ) -> Result<bool, sqlx::Error> {
        let Some(grant) = find_grant(
            tx,
            key,
            self.agent,
            self.token,
            None,
            Some(self.grant),
            false,
        )
        .await?
        else {
            return Ok(false);
        };
        Ok(gateway_binding(tx, grant, self.agent, self.token)
            .await?
            .as_ref()
            == Some(self))
    }
}

async fn gateway_binding(
    tx: &mut Transaction<'_, Postgres>,
    grant: Grant,
    agent: i32,
    token: i32,
) -> Result<Option<RuntimeGateway>, sqlx::Error> {
    if grant.context_key.starts_with("deep:") && grant.attempt_key.is_none() {
        let binding:Option<(Uuid,i32,String)>=sqlx::query_as(
            "SELECT s.id,s.requester_user_id,CASE WHEN a.provider_metadata @> '{\"model_passthrough\":true}'
               THEN s.target#>>'{metadata,native_external,profile_model}'
               ELSE COALESCE(NULLIF(a.runtime_model,''),h.model) END
             FROM public.deep_sessions s JOIN public.deep_submissions d ON d.session_id=s.id
             JOIN public.agent_harnesses a ON a.agent_id=s.agent_id
             JOIN public.harnesses h ON h.id=a.harness_id
             WHERE d.id=$1 AND s.agent_id=$2 AND s.requester_user_id IS NOT NULL
               AND 'deep:'||s.id::text||':submission:'||d.id::text=$3
               AND d.inference_admission->'native_runtime_grant'=to_jsonb($4::uuid)
               AND d.inference_admission @> '{\"native_external\":true,\"sent\":true}'
               AND 'harness:'||a.id::text=$5
               AND a.provider_metadata @> '{\"galaris_extensions\":true,\"run_scoped_llm\":true}'
               AND starts_with(a.provider_metadata->>'model_gateway','galaris')
             FOR SHARE OF s,d,a,h")
            .bind(grant.run_key).bind(agent).bind(&grant.context_key).bind(grant.id)
            .bind(&grant.target_ref).fetch_optional(&mut **tx).await?;
        return Ok(binding.map(|(session, requester, model)| RuntimeGateway {
            grant: grant.id,
            token,
            agent,
            requester,
            run: grant.run_key,
            source: GatewaySource::Deep { session },
            model,
        }));
    }
    let (Some(work), Some(attempt)) = (
        grant
            .context_key
            .strip_prefix("work:")
            .and_then(|id| Uuid::parse_str(id).ok()),
        grant.attempt_key,
    ) else {
        return Ok(None);
    };
    let binding: Option<(i32, String)> = sqlx::query_as(
        "SELECT w.requester_user_id,CASE WHEN a.provider_metadata @> '{\"model_passthrough\":true}'
            THEN t.data#>>'{native_external,target,profile_model}'
            ELSE COALESCE(NULLIF(a.runtime_model,''),h.model) END
         FROM public.work w JOIN public.work_attempts t ON t.work_id=w.id
         JOIN public.agent_harnesses a ON a.agent_id=w.agent_id
         JOIN public.harnesses h ON h.id=a.harness_id
         WHERE w.id=$1 AND t.id=$2 AND w.agent_id=$3 AND w.requester_user_id IS NOT NULL
         AND t.data->'native_runtime_grant'=to_jsonb($4::uuid) AND t.data ? 'external_sent'
         AND 'harness:'||a.id::text=$5
         AND a.provider_metadata @> '{\"galaris_extensions\":true,\"run_scoped_llm\":true}'
         AND starts_with(a.provider_metadata->>'model_gateway','galaris')
         FOR SHARE OF w,t,a,h",
    )
    .bind(work)
    .bind(attempt)
    .bind(agent)
    .bind(grant.id)
    .bind(&grant.target_ref)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(binding.map(|(requester, model)| RuntimeGateway {
        grant: grant.id,
        token,
        agent,
        requester,
        run: grant.run_key,
        source: GatewaySource::Work { work, attempt },
        model,
    }))
}

async fn checked_grant(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    credential: &str,
    agent: i32,
    token: i32,
) -> Result<Option<Grant>, sqlx::Error> {
    if credential.is_empty() {
        return Ok(None);
    }
    find_grant(tx, key, agent, token, Some(credential), None, false).await
}

// Only the human review path can look up an already bound grant by ID.
// Public transport authentication always supplies the credential and bearer.
pub(crate) async fn review_grant(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    token: i32,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    Ok(find_grant(tx, key, agent, token, None, Some(id), true)
        .await?
        .is_some())
}

pub(super) async fn review_action(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    request: Uuid,
) -> Result<Option<Grant>, sqlx::Error> {
    let binding: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT g.id,g.token_id FROM public.service_action_authorizations r
         JOIN public.runtime_run_grants g ON g.id=r.runtime_grant_id AND g.agent_id=r.agent_id
         WHERE r.id=$1 AND r.agent_id=$2 AND r.source='runtime'",
    )
    .bind(request)
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((id, token)) = binding else {
        return Ok(None);
    };
    find_grant(tx, key, agent, token, None, Some(id), true).await
}

pub(super) async fn control_grant(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    secret: &str,
    agent: i32,
    token: i32,
) -> Result<Option<Grant>, sqlx::Error> {
    if secret.is_empty() {
        return Ok(None);
    }
    find_grant(tx, key, agent, token, Some(secret), None, true).await
}
async fn live_assignment(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    token: i32,
    credential: Option<&str>,
    review: Option<Uuid>,
) -> Result<Option<Grant>, sqlx::Error> {
    let grant=sqlx::query_as::<_,Grant>(
        "SELECT g.id,g.run_key,g.attempt_key,g.target_ref,g.target_revision,g.context_key,g.context_fingerprint,
                g.agent_id,a.user_id AS owner,a.authorization_version AS version,
                assignment.id AS target,assignment.revision
        FROM public.runtime_run_grants g
        JOIN public.agent_mcp_tokens t ON t.id=g.token_id AND t.agent_id=g.agent_id AND t.enabled AND t.hidden
        JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
        JOIN public.users owner ON owner.id=a.user_id AND owner.is_active
        JOIN public.agent_harnesses assignment ON assignment.agent_id=a.id AND assignment.harness_id=a.work_harness_id
        JOIN public.harnesses h ON h.id=assignment.harness_id AND h.enabled AND h.deleted_at IS NULL
        WHERE g.agent_id=$1 AND g.token_id=$2 AND ((g.credential_hash=$3 AND g.actor_key=$4) OR g.id=$5)
          AND g.runtime='openai_messages' AND assignment.provider_code=g.runtime AND h.provider_code=g.runtime
          AND a.agent_driver=h.driver_code AND h.driver_code=g.runtime AND assignment.lifecycle_status='ready'
          AND g.target_ref='harness:'||assignment.id::text AND g.target_revision=assignment.revision::text
          AND g.active AND (g.expires_at IS NULL OR g.expires_at>clock_timestamp())
        FOR SHARE OF g,t,a,owner,assignment,h")
        .bind(agent).bind(token).bind(credential.map(|value|fingerprint(key,json!(value))).transpose()?)
        .bind(credential.map(|value|hex::encode(Sha256::digest(value.as_bytes())))).bind(review)
        .fetch_optional(&mut **tx).await?;
    let Some(g) = grant else { return Ok(None) };
    match configuration::load_for_execution(tx, "openai_messages").await {
        Ok(policy) if !policy.disabled_capabilities.contains("execute") => (),
        Err(configuration::ReadError::Database(error)) => return Err(error),
        _ => return Ok(None),
    }
    Ok(Some(g))
}

async fn find_grant(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    token: i32,
    credential: Option<&str>,
    review: Option<Uuid>,
    control: bool,
) -> Result<Option<Grant>, sqlx::Error> {
    let Some(g) = live_assignment(tx, key, agent, token, credential, review).await? else {
        return Ok(None);
    };
    let snapshot = if let Some(work) = g.context_key.strip_prefix("work:") {
        let (Ok(work), Some(attempt)) = (Uuid::parse_str(work), g.attempt_key) else {
            return Ok(None);
        };
        match tool_effects::runtime_snapshot(tx, agent, work, attempt).await? {
            Some(legacy) => Some(legacy),
            None => {
                crate::app::orchestration::work::native_text::managed_snapshot(
                    tx, key, agent, work, attempt, g.run_key, g.id, token, control,
                )
                .await?
            }
        }
    } else if g.context_key == format!("principal:runtime:{}", g.run_key) {
        Some(json!({}))
    } else {
        let legacy = runtime_snapshot::snapshot(
            tx,
            agent,
            &g.context_key,
            g.run_key,
            &g.target_ref,
            &g.target_revision,
        )
        .await?;
        if legacy.is_none() && g.context_key.starts_with("deep:") && g.attempt_key.is_none() {
            crate::app::services::round_requests::managed_deep_snapshot(
                tx,
                key,
                agent,
                &g.context_key,
                g.run_key,
                g.id,
                token,
            )
            .await?
        } else {
            legacy
        }
    };
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    let live = fingerprint(key, json!({"configuration":{},"context":snapshot}))?;
    if !bool::from(live.as_bytes().ct_eq(g.context_fingerprint.as_bytes())) {
        return Ok(None);
    }
    Ok(still_active(tx, g.id).await?.then_some(g))
}

async fn still_active(db: &mut sqlx::PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    // FOR SHARE protects against revocation but the clock keeps advancing
    // while a lease renewal finishes. Check expiry after obtaining the run.
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.runtime_run_grants WHERE id=$1
         AND active AND (expires_at IS NULL OR expires_at>clock_timestamp()))",
    )
    .bind(id)
    .fetch_one(db)
    .await
}

/// Only Work can supply a live, locked reservation. The context secret is
/// never returned to the user or recorded in the public attempt projection.
pub(crate) async fn issue_work(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    work: Uuid,
    attempt: Uuid,
    run: Uuid,
    target: &crate::app::harnesses::external::Target,
) -> Result<Option<String>, sqlx::Error> {
    let Some(token) = target.principal else {
        return Ok(None);
    };
    let id = Uuid::new_v4();
    let credential = key.encrypt(&format!("runtime-run:{id}:{}", Uuid::new_v4()));
    let context = format!("work:{work}");
    let marked=sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object('native_runtime_grant',$2::uuid)
        WHERE id=$1 AND NOT data ? 'native_runtime_grant' AND data ? 'external_sent'")
        .bind(attempt).bind(id).execute(&mut **tx).await?;
    if marked.rows_affected() != 1 {
        return Ok(None);
    }
    let Some(snapshot) = crate::app::orchestration::work::native_text::managed_snapshot(
        tx, key, agent, work, attempt, run, id, token, false,
    )
    .await?
    else {
        return Ok(None);
    };
    let digest = fingerprint(key, json!({"configuration":{},"context":snapshot}))?;
    super::revoke_contexts_in(tx, agent, std::slice::from_ref(&context)).await?;
    sqlx::query("INSERT INTO public.runtime_run_grants(id,agent_id,token_id,credential_hash,actor_key,context_fingerprint,runtime,context_key,run_key,attempt_key,target_ref,target_revision)
        VALUES($1,$2,$3,$4,$5,$6,'openai_messages',$7,$8,$9,$10,$11)")
        .bind(id).bind(agent).bind(token).bind(fingerprint(key,json!(credential))?)
        .bind(hex::encode(Sha256::digest(credential.as_bytes()))).bind(digest).bind(context)
        .bind(run).bind(attempt).bind(format!("harness:{}",target.assignment)).bind(target.revision.to_string())
        .execute(&mut **tx).await?;
    Ok(Some(credential))
}

pub(crate) async fn issue_deep(
    tx: &mut Transaction<'_, Postgres>,
    key: &Encryption,
    agent: i32,
    session: Uuid,
    run: Uuid,
    target: &crate::app::harnesses::external::Target,
) -> Result<Option<String>, sqlx::Error> {
    let Some(token) = target.principal else {
        return Ok(None);
    };
    let id = Uuid::new_v4();
    let context = format!("deep:{session}:submission:{run}");
    let changed=sqlx::query("UPDATE public.deep_submissions SET inference_admission=inference_admission||jsonb_build_object('native_runtime_grant',$2::uuid) WHERE id=$1 AND NOT inference_admission ? 'native_runtime_grant' AND inference_admission ? 'sent'")
 .bind(run).bind(id).execute(&mut **tx).await?;
    if changed.rows_affected() != 1 {
        return Ok(None);
    }
    let Some(snapshot) = crate::app::services::round_requests::managed_deep_snapshot(
        tx, key, agent, &context, run, id, token,
    )
    .await?
    else {
        return Ok(None);
    };
    let credential = key.encrypt(&format!("runtime-run:{id}:{}", Uuid::new_v4()));
    let digest = fingerprint(key, json!({"configuration":{},"context":snapshot}))?;
    super::revoke_contexts_in(tx, agent, std::slice::from_ref(&context)).await?;
    sqlx::query("INSERT INTO public.runtime_run_grants(id,agent_id,token_id,credential_hash,actor_key,context_fingerprint,runtime,context_key,run_key,target_ref,target_revision,expires_at)
 VALUES($1,$2,$3,$4,$5,$6,'openai_messages',$7,$8,$9,$10,clock_timestamp()+interval '7 days')")
 .bind(id).bind(agent).bind(token).bind(fingerprint(key,json!(credential))?).bind(hex::encode(Sha256::digest(credential.as_bytes()))).bind(digest).bind(context)
 .bind(run).bind(format!("harness:{}",target.assignment)).bind(target.revision.to_string()).execute(&mut **tx).await?;
    Ok(Some(credential))
}
