//! Read the existing managed actor of a recorded Task run. This does not
//! issue, renew or revoke a grant, reserve a lease, or authorize a dispatch.

use std::fmt::Write;

use galaris_database::{Error, PgConnection, Row, query};
use galaris_params::ParameterEncryption;
use galaris_task::recent_read::uuid;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

use crate::private_file_create_authorization::FingerprintKey;

const READ: &str = r#"
    SELECT g.id::text AS grant_id, g.actor_key, g.credential_hash,
           g.context_fingerprint, g.runtime, g.target_ref, g.target_revision,
           t.objective, t.effort, p.value AS enabled,
           saved.checkpoint #>> '{data,run_context}' AS sealed
      FROM public.tasks t
      JOIN public.task_attempts a ON a.task_id = t.id AND a.id = $2::text::uuid
      JOIN public.runtime_run_grants g ON g.agent_id = t.agent_id
           AND g.context_key = 'task:' || t.id::text
           AND g.attempt_key = a.id AND g.run_key = $3::text::uuid
      JOIN public.agents owner ON owner.id = g.agent_id AND owner.deleted_at IS NULL
      JOIN public.agent_mcp_tokens m ON m.id = g.token_id AND m.agent_id = owner.id
           AND m.hidden AND m.enabled
      JOIN public.agent_harnesses h ON h.agent_id = owner.id AND h.provider_code = g.runtime
           AND h.harness_id IS NULL AND h.lifecycle_status = 'ready'
           AND g.target_ref = 'harness:' || h.id::text AND g.target_revision = h.revision::text
      LEFT JOIN public.params p ON p.name = CASE g.runtime
           WHEN 'codex' THEN 'harness.codex.enabled'
           WHEN 'deepseek_harness' THEN 'harness.deepseek.enabled' END
      CROSS JOIN LATERAL (
          SELECT a.data->'agent_run' AS trace, a.data->'agent_checkpoint' AS checkpoint,
                 t.data->'_agent_run_checkpoint' AS current_checkpoint
      ) saved
     WHERE t.id = $1::text::uuid AND t.agent_id = $4
       AND t.deleted_at IS NULL AND NOT t.cancel_requested AND t.status NOT IN ('ERROR', 'SUCCESS')
       AND g.runtime IN ('codex', 'deepseek_harness') AND g.active
       AND (g.expires_at IS NULL OR g.expires_at > clock_timestamp())
       AND coalesce((h.provider_metadata->'target_internal') IN
                    ('false'::jsonb, 'null'::jsonb, '0'::jsonb, '""'::jsonb, '{}'::jsonb, '[]'::jsonb), true)
       AND saved.trace = t.data->'_agent_run_identity'
       AND saved.trace->>'schema_version' = 'galaris.agent-run-identity/v1'
       AND saved.trace->>'task_id' = t.id::text
       AND saved.trace->>'attempt_id' = a.id::text
       AND saved.trace->>'request_run_id' = g.run_key::text
       AND saved.trace->>'driver_code' = 'openai_messages'
       AND saved.trace->>'transport' = 'chat_completions'
       AND saved.trace->>'provider_code' = g.runtime
       AND saved.trace->>'target_ref' = g.target_ref
       AND saved.trace->>'target_revision' = g.target_revision
       AND saved.checkpoint->'schema_version' = '1'::jsonb
       AND saved.checkpoint->>'request_run_id' = g.run_key::text
       AND saved.checkpoint->>'driver_code' = 'openai_messages'
       AND saved.checkpoint->>'status' IN ('running', 'waiting_for_authorization')
       AND saved.checkpoint->>'runtime_run_id' = g.actor_key
       AND saved.checkpoint #> '{data,version}' = '1'::jsonb
       AND jsonb_typeof(saved.checkpoint #> '{data,run_context}') = 'string'
       AND octet_length(saved.checkpoint #>> '{data,run_context}') <= 4096
       AND saved.checkpoint = saved.current_checkpoint
     LIMIT 2
"#;

/// IDs from the Task owner's persisted admission. The attempt here is the one
/// that last journaled the actor, not a proposal for a replacement lease.
pub struct RecordedTaskRun<'a> {
    pub agent_id: i32,
    pub task_id: &'a str,
    pub attempt_id: &'a str,
    pub run_id: &'a str,
}

/// A point-in-time reconciliation identity. It intentionally contains no
/// bearer, run-context credential, output, or proof of dispatch permission.
pub struct ManagedRunIdentity {
    pub grant_id: String,
    pub actor_key: String,
    pub provider: String,
    pub target_ref: String,
    pub target_revision: String,
}

fn is_canonical_uuid(value: &str) -> bool {
    uuid(value).as_deref() == Some(value)
}

fn actor_key(credential: &str) -> String {
    digest(&SHA256, credential.as_bytes()).as_ref().iter().fold(
        String::with_capacity(64),
        |mut encoded, byte| {
            write!(&mut encoded, "{byte:02x}").expect("String writes cannot fail");
            encoded
        },
    )
}

fn matches_credential(
    encryption: &ParameterEncryption,
    fingerprint: &FingerprintKey,
    sealed: &str,
    grant: &str,
    actor: &str,
    expected_hash: &str,
) -> Result<bool, Error> {
    let Ok(credential) = encryption.decrypt_credential(sealed) else {
        return Ok(false);
    };
    if actor_key(&credential) != actor {
        return Ok(false);
    }
    let Ok(plaintext) = encryption.decrypt_credential(&credential) else {
        return Ok(false);
    };
    let matches_grant = plaintext
        .strip_prefix("runtime-run:")
        .and_then(|value| value.split_once(':'))
        .is_some_and(|(id, nonce)| id == grant && is_canonical_uuid(nonce));
    Ok(matches_grant && fingerprint.fingerprint_json(&Value::String(credential))? == expected_hash)
}

fn bridge_enabled(value: Option<&str>) -> bool {
    // Both bridge declarations default to true when no value is stored.
    // Include the four information separators recognized by Python str.strip.
    matches!(
        value
            .unwrap_or("true")
            .trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Match the last journal and its active grant in a single PostgreSQL snapshot.
/// Run this before replacing the current Task admission. An expired Task lease
/// can be inspected, but a revoked/expired grant or a completed/child-wait
/// checkpoint is not recoverable by this active-grant read. The caller must
/// use independent owner admission before any actor or provider call.
pub async fn read_recorded_task_actor(
    db: &mut PgConnection,
    encryption: &ParameterEncryption,
    fingerprint: &FingerprintKey,
    run: &RecordedTaskRun<'_>,
) -> Result<Option<ManagedRunIdentity>, Error> {
    if run.agent_id <= 0
        || ![run.task_id, run.attempt_id, run.run_id]
            .into_iter()
            .all(is_canonical_uuid)
    {
        return Ok(None);
    }
    let rows = query(READ)
        .bind(run.task_id)
        .bind(run.attempt_id)
        .bind(run.run_id)
        .bind(run.agent_id)
        .fetch_all(db)
        .await?;
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    if !bridge_enabled(row.try_get("enabled")?) {
        return Ok(None);
    }
    let objective: Option<&str> = row.try_get("objective")?;
    let effort: &str = row.try_get("effort")?;
    let context = json!({
        "context": {"task_id": run.task_id, "objective": objective, "effort": effort},
        "configuration": {}
    });
    if fingerprint.fingerprint_json(&context)? != row.try_get::<&str, _>("context_fingerprint")? {
        return Ok(None);
    }
    let grant_id: &str = row.try_get("grant_id")?;
    let actor_key: &str = row.try_get("actor_key")?;
    if !matches_credential(
        encryption,
        fingerprint,
        row.try_get("sealed")?,
        grant_id,
        actor_key,
        row.try_get("credential_hash")?,
    )? {
        return Ok(None);
    }
    Ok(Some(ManagedRunIdentity {
        grant_id: grant_id.to_owned(),
        actor_key: actor_key.to_owned(),
        provider: row.try_get("runtime")?,
        target_ref: row.try_get("target_ref")?,
        target_revision: row.try_get("target_revision")?,
    }))
}

#[cfg(test)]
#[path = "runtime_run_grants_tests.rs"]
mod tests;
