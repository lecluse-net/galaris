//! Bounded view of a paid analysis. No lease, dispatch or raw checkpoint
//! leaves this port. A stored result is not proof of current source access.
pub(crate) mod analyze;
mod cancel;
use crate::app::{
    document::work_files, harness::contracts::InferenceError, services::native_capabilities,
};
pub(crate) use cancel::{cancel, cancel_snapshot, drain_with_deadline};
#[cfg(test)]
pub(crate) use cancel::drain_cancellations;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid analysis identifier.");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) struct Permit {
    pub(crate) service: i32,
    pub(crate) connection: i32,
    agent: i32,
    requester: i32,
    work: Option<Uuid>,
    files: i32,
    scope: String,
}

pub(crate) async fn authorize(
    tx: &mut Tx<'_>,
    agent: i32,
    task: Option<(Uuid, i32)>,
) -> Result<Permit, InferenceError> {
    offer(tx,agent,task,&mut Default::default()).await
}

pub(crate) async fn offer(
    tx: &mut Tx<'_>,
    agent: i32,
    task: Option<(Uuid, i32)>,
    approval: &mut native_capabilities::ConversationApproval,
) -> Result<Permit, InferenceError> {
    let (service, connection, files, scope) =
        native_capabilities::analysis_access(tx, agent, approval).await?;
    let (work, requester) = match task {
        Some((work, user)) => (Some(work), user),
        None => (
            None,
            crate::app::agent::lock_manager(tx, agent)
                .await
                .map_err(storage)?
                .ok_or(InferenceError::Storage)?,
        ),
    };
    if !crate::core::authorize::lock_any(
        tx,
        requester,
        None,
        &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
    )
    .await
    .map_err(storage)?
    {
        return Err(DENIED);
    }
    Ok(Permit {
        service,
        connection,
        agent,
        requester,
        work,
        files,
        scope,
    })
}
pub(crate) fn schema() -> Value {
    json!({"type":"object","properties":{"run_id":{"type":"string"}},"required":["run_id"],"additionalProperties":false})
}

impl Permit {
    async fn source(
        &self,
        tx: &mut Tx<'_>,
        owner: i32,
        work: Option<Uuid>,
        uri: &str,
        revision: Value,
    ) -> Result<(String, Source), InferenceError> {
        self.require_scope(tx, owner).await?;
        #[cfg(target_os = "linux")]
        if owner == self.agent
            && revision.is_null()
            && let Some(id) = crate::app::file_share::managed::source_id(uri)
        {
            if let Some((parent,_))=crate::app::file_share::attachment_ids(uri)
                && let Some(target)=sqlx::query_scalar::<_,Option<i32>>("SELECT owner_agent_id FROM documents WHERE id=$1 AND deleted_at IS NULL FOR SHARE")
                    .bind(parent).fetch_optional(&mut **tx).await.map_err(storage)?.flatten()
            {
                self.require_scope(tx,target).await?;
            }
            let root = crate::core::storage::configured_file_root().ok_or(DENIED)?;
            let file = crate::app::file_share::managed::text_source(tx, owner, self.requester, uri)
                .await?;
            match file.media_type.as_str() {
                "application/pdf" if (1..=64 * 1024 * 1024).contains(&file.size) => {
                    return Ok((file.sha256, Source::Pdf(id)));
                }
                "text/plain" if (1..=8_000_000).contains(&file.size) => {
                    let bytes = crate::core::storage::read_immutable_file(tx, &root, id)
                        .await
                        .map_err(|_| DENIED)?;
                    let text = String::from_utf8(bytes).map_err(|_| INVALID)?;
                    if text.contains('\0') || text.trim().is_empty() {
                        return Err(INVALID);
                    }
                    return Ok((file.sha256, Source::Text(text)));
                }
                _ => return Err(DENIED),
            }
        }
        #[cfg(target_os = "linux")]
        if owner == self.agent && revision.is_null() && uri.starts_with("chat://") {
            let (id, hash) = crate::app::messenger::native_resources::published_pdf(
                tx,
                self.agent,
                self.requester,
                uri,
            )
            .await?
            .ok_or(DENIED)?;
            return Ok((hash, Source::Pdf(id)));
        }
        let path = if let Some(path) = uri.strip_prefix("document://") {
            path
        } else if owner == self.agent && work.is_some() && self.work == work {
            uri.strip_prefix("data://").ok_or(DENIED)?
        } else {
            return Err(DENIED);
        };
        let source = Uuid::parse_str(path).map_err(|_| DENIED)?;
        let (source_owner,checksum,content):(Option<i32>,String,String)=sqlx::query_as(
            "SELECT owner_agent_id,encode(sha256(convert_to(content,'UTF8')),'hex'),content FROM public.documents
             WHERE id=$1 AND deleted_at IS NULL AND content IS NOT NULL AND octet_length(content)<=8000000 FOR SHARE")
            .bind(source).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        // The analysis owner is checked and locked once for this transaction.
        if let Some(target) = source_owner.filter(|&target| target != owner) {
            self.require_scope(tx, target).await?;
        }
        let info = work_files::read(
            tx,
            self.requester,
            self.agent,
            self.work,
            "file_info",
            json!({"uri":uri,"include_checksum":true}),
            false,
        )
        .await?;
        let (checksum, text) = if !revision.is_null() && revision != info["revision"] {
            let pinned: i32 = serde_json::from_value(revision.clone()).map_err(|_| DENIED)?;
            if pinned < 1 || !uri.starts_with("document://") {
                return Err(DENIED);
            }
            let (digest, body, _) =
                work_files::sealed_text(tx, self.requester, self.agent, source, pinned).await?;
            (digest, body)
        } else {
            if checksum != info["checksum"] {
                return Err(DENIED);
            }
            (checksum, content)
        };

        Ok((checksum, Source::Text(text)))
    }
    pub(crate) fn signature(&self) -> [u8; 32] {
        Sha256::digest(json!([self.files, self.scope, self.requester, self.work]).to_string())
            .into()
    }
    async fn require_scope(&self, tx: &mut Tx<'_>, target: i32) -> Result<(), InferenceError> {
        if self.scope == "all" || target == self.agent {
            return Ok(());
        }
        if self.scope != "team" {
            return Err(DENIED);
        }
        sqlx::query_scalar::<_,i32>("SELECT team_id FROM public.agent_team_peers
              WHERE agent_id=$1 AND peer_id=$2 ORDER BY team_id LIMIT 1 FOR SHARE")
            .bind(self.agent).bind(target).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        Ok(())
    }
    /// Rebind the recorded analysis to its source, without fetching text,
    /// restoring an answer or comparing a later status with the receipt.
    pub(crate) async fn authorize_observation(
        &self, tx: &mut Tx<'_>, args: &serde_json::Map<String, Value>, result: &Value,
    ) -> Result<(), InferenceError> {
        let id = args.get("run_id").and_then(Value::as_str)
            .and_then(|v| Uuid::parse_str(v).ok()).ok_or(DENIED)?;
        let page = result;
        let (owner, work, uri, revision, expected): (i32, Option<Uuid>, String, Option<Value>, Option<String>) =
            sqlx::query_as("SELECT r.agent_id,r.work_id,r.input->>'uri',r.input->'revision',
                                   r.checkpoint->>'source_sha256'
                FROM public.llm_document_analyses r
                JOIN public.agents a ON a.id=r.agent_id AND a.deleted_at IS NULL
                WHERE r.id=$1 AND jsonb_typeof(r.input->'uri')='string' FOR SHARE OF r,a")
            .bind(id).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        let revision = revision.unwrap_or(Value::Null);
        if page["run_id"] != json!(id) || page["source_uri"] != uri || page["source_revision"] != revision {
            return Err(DENIED);
        }
        self.require_scope(tx, owner).await?;
        #[cfg(target_os = "linux")]
        if owner == self.agent && revision.is_null() {
            if crate::app::file_share::managed::source_id(&uri).is_some() {
                if let Some((parent, _)) = crate::app::file_share::attachment_ids(&uri) {
                    self.require_source_owner(tx, parent).await?;
                }
                return crate::app::file_share::managed::text_source(tx, owner, self.requester, &uri)
                    .await.map(drop);
            }
            if uri.starts_with("chat://") {
                crate::app::messenger::native_resources::published_pdf(tx, owner, self.requester, &uri)
                    .await?.ok_or(DENIED)?;
                return Ok(());
            }
        }
        let path = uri.strip_prefix("document://").or_else(|| {
            uri.strip_prefix("data://").filter(|_| owner == self.agent && work.is_some() && self.work == work)
        }).ok_or(DENIED)?;
        let source = Uuid::parse_str(path).map_err(|_| DENIED)?;
        self.require_source_owner(tx, source).await?;
        work_files::authorize_observation(
            tx, self.requester, self.agent, self.work, &uri, "file_info", &json!({"uri":uri}),
        ).await?;
        if !revision.is_null() {
            let pinned: i32 = serde_json::from_value(revision).map_err(|_| DENIED)?;
            let (current, digest): (i32, Option<String>) = sqlx::query_as(
                "SELECT revision,encode(sha256(convert_to(content,'UTF8')),'hex')
                 FROM public.documents WHERE id=$1 AND deleted_at IS NULL FOR SHARE"
            ).bind(source).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
            let checksum = if pinned == current {
                digest.ok_or(DENIED)?
            } else if pinned > 0 && pinned < current && uri.starts_with("document://") {
                work_files::sealed_text(tx, self.requester, self.agent, source, pinned).await?.0
            } else {
                return Err(DENIED);
            };
            if expected.as_deref().is_some_and(|h| !h.is_empty() && h != checksum)
                || page["output"]["source_sha256"].as_str().is_some_and(|h| h != checksum)
            {
                return Err(DENIED);
            }
        }
        Ok(())
    }

    async fn require_source_owner(&self, tx: &mut Tx<'_>, source: Uuid) -> Result<(), InferenceError> {
        if let Some(target) = sqlx::query_scalar::<_, Option<i32>>(
            "SELECT owner_agent_id FROM documents WHERE id=$1 AND deleted_at IS NULL FOR SHARE"
        ).bind(source).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)? {
            self.require_scope(tx, target).await?;
        }
        Ok(())
    }

    pub(crate) async fn read(
        &self,
        tx: &mut Tx<'_>,
        args: &serde_json::Map<String, Value>,
    ) -> Result<Value, InferenceError> {
        let id = args
            .get("run_id")
            .and_then(Value::as_str)
            .filter(|_| args.len() == 1)
            .and_then(|v| Uuid::parse_str(v).ok())
            .ok_or(INVALID)?;
        let (owner,work,uri,revision,expected,status,output,error)=sqlx::query_as::<_,(i32,Option<Uuid>,String,Option<Value>,Option<String>,String,Option<Value>,Option<Value>)>(
            "SELECT r.agent_id,r.work_id,r.input->>'uri',r.input->'revision',r.checkpoint->>'source_sha256',
                    r.status,r.output,r.error FROM public.llm_document_analyses r
             JOIN public.agents a ON a.id=r.agent_id AND a.deleted_at IS NULL
             WHERE r.id=$1 AND jsonb_typeof(r.input->'uri')='string'
               AND (NOT coalesce(r.checkpoint ? 'evidence_digest',false)
                    OR (NOT coalesce(r.output ? 'answer',false)
                        AND (r.status<>'success' OR jsonb_typeof(r.output->'answer_digest')='string')))
               AND coalesce(octet_length(r.output::text),0)+coalesce(octet_length(r.error::text),0)<=1000000
             FOR SHARE OF r,a").bind(id).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        let revision = revision.unwrap_or(Value::Null);
        let (checksum, _) = self.source(tx, owner, work, &uri, revision.clone()).await?;
        if expected
            .as_deref()
            .is_some_and(|h| !h.is_empty() && h != checksum)
            || output
                .as_ref()
                .and_then(|v| v["source_sha256"].as_str())
                .is_some_and(|h| h != checksum)
            || !matches!(
                status.as_str(),
                "queued" | "running" | "cancelling" | "success" | "error" | "cancelled" | "unknown"
            )
        {
            return Err(DENIED);
        }
        let mut output = output;
        if let Some(data) = output.as_mut()
            && data.get("answer_digest").is_some()
        {
            if status != "success"
                || data["source_sha256"] != checksum
                || data.get("answer").is_some()
            {
                return Err(DENIED);
            }
            analyze::evidence::restore_answer(tx, id, owner, data).await?;
        }
        let error = if let Some(error) = error.filter(|v| !v.is_null()) {
            if !error["code"].is_string() || !error["message"].is_string() {
                return Err(DENIED);
            }
            Value::Object(
                [
                    "code",
                    "message",
                    "phase",
                    "cause_type",
                    "http_status",
                    "locations",
                    "preparation",
                ]
                .into_iter()
                .map(|k| (k.into(), error[k].clone()))
                .collect(),
            )
        } else {
            Value::Null
        };
        Ok(
            json!({"analysis_id":id,"run_id":id,"status":status,"output":output,"error":error,"source_uri":uri,"source_revision":revision}),
        )
    }
}

enum Source {
    Text(String),
    #[cfg(target_os = "linux")]
    Pdf(Uuid),
}
