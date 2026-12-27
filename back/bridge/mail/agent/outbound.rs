//! Approval seals a durable MIME. Only the transaction changing claimed to
//! submitting can use it. A lost server reply never authorizes a second DATA.
use super::*;
use crate::app::services::native_capabilities::mail::Account;
use crate::bridge::mail::smtp::{self, Submission};
use axum::body::Bytes;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;
mod attachments;
mod message;
mod origin;
pub(in crate::bridge::mail) use message::Message;
pub(in crate::bridge::mail) use attachments::{Attachment,limit as attachment_limit};
use message::VERSION;
pub(super) use origin::Origin;
const DENY: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Delivery {
    pub id: Uuid,
    pub message_id: String,
    pub args: Value,
    pub rendered: Value,
    pub delegate: Option<i32>,
    pub attachment_work: Option<Uuid>,
    pub binding: String,
    sender: String,
    recipients: Vec<String>,
    mime: Bytes,
}

impl Delivery {
    pub(super) async fn freeze(
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        account: &Account,
        args: &Value,
        filters: Value,
        email: &str,
        configuration: [u8; 32],
        approver: &Value,
        operation: Read,
        mut source: Option<&mut Origin>,
        scope: DeliveryScope,
        settings: &Value,
    ) -> Result<Self, InferenceError> {
        let DeliveryScope { work, expected, .. } = scope;
        let (kind, mail) = match (operation, source.as_deref()) {
            (Read::Change(Change::Send), None) => ("send", Message::parse(filters, email)),
            (Read::Change(Change::Reply), Some(original)) => {
                ("reply", original.compose(Change::Reply, filters, email))
            }
            (Read::Change(Change::Forward), Some(original)) => {
                ("forward", original.compose(Change::Forward, filters, email))
            }
            _ => return Err(DENY),
        };
        let mut mail = mail.ok_or(InferenceError::InvalidRequest(
            "Invalid email or unsupported attachment.",
        ))?;
        mail.attachments = Box::pin(attachments::export(
            tx,
            agent,
            work,
            &mail.attachment_uris,
            settings,
        ))
        .await?;
        let attachment_work = work.filter(|_| !mail.attachments.is_empty());
        let origin_reference = if let Some(original) = &mut source
            && original.include_files
        {
            mail.attachments.append(&mut original.files);
            let per_file = attachment_limit(settings, "max_attachment_mb", 10)?;
            let mut remaining = attachment_limit(settings, "max_total_attachment_mb", 20)?;
            for file in &mail.attachments {
                if file.content.len() > per_file {
                    return Err(DENY);
                }
                remaining = remaining.checked_sub(file.content.len()).ok_or(DENY)?;
            }
            Some(original.reference())
        } else {
            None
        };
        let metadata = json!(
            mail.attachments
                .iter()
                .map(attachments::Attachment::metadata)
                .collect::<Vec<_>>()
        );
        // Admission locked this agent and manager in the caller's transaction.
        let owner = account.owner;
        let connection = account.id;
        let reviewer = match approver {
            Value::Null => owner,
            Value::String(s) if s.trim().is_empty() => owner,
            Value::String(s) => s.trim().parse::<i32>().map_err(|_| DENY)?,
            Value::Number(n) => n.as_i64().and_then(|v| i32::try_from(v).ok()).ok_or(DENY)?,
            _ => return Err(DENY),
        };
        let delegate = (reviewer != owner).then_some(reviewer);
        if delegate.is_some() {
            crate::core::user::lock_active(tx, reviewer)
                .await
                .map_err(|_| STORAGE)?
                .ok_or(DENY)?;
        }
        let fingerprint = mail.fingerprint().ok_or(DENY)?;
        let sign = |id: Uuid, message_id: &str, mime: &[u8]| -> Result<String, InferenceError> {
            let mut encoded = serde_json::to_vec(&(
                connection,
                agent,
                owner,
                &mail.sender,
                &mail.key,
                id,
                message_id,
                &fingerprint,
                &configuration,
                hex::encode(Sha256::digest(mime)),
            ))
            .map_err(|_| STORAGE)?;
            if let Some(work) = attachment_work {
                encoded.extend_from_slice(work.as_bytes());
            }
            if let Some(reference) = origin_reference {
                encoded.extend_from_slice(b"forward-attachments:");
                encoded.extend_from_slice(reference.as_bytes());
            }
            Ok(hex::encode(
                key.authenticate(b"galaris-smtp-submission/v1:", &encoded),
            ))
        };
        // Only the first preparation can create a delivery. Revalidation
        // still checks the current authorization, documents and fingerprint,
        // but never constructs or uploads another copy of the signed MIME.
        let inserted = if expected.is_some() {
            None
        } else {
            let id = Uuid::new_v4();
            let message_id = mail.message_id(id);
            let mime = mail.build(&message_id);
            let binding = sign(id, &message_id, &mime)?;
            let inserted = sqlx::query("INSERT INTO public.mail_outbound_deliveries(
                id,agent_id,connection_id,agent_label,sender_address,delivery_kind,to_addresses,cc_addresses,bcc_addresses,
                subject,body,html_body,idempotency_key,payload_fingerprint,rfc_message_id,ai_disclosure_version,
                status,raw_message,mcp_recovery_binding,approver_user_id,accepted_recipients,rejected_recipients,attachment_metadata)
                SELECT $1,id,$3,btrim(concat_ws(' ',first_name,last_name)),$4,$18,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,
                       'claimed',$15,$16,$17,0,0,$19 FROM public.agents WHERE id=$2 AND user_id=$20 AND deleted_at IS NULL
                ON CONFLICT ON CONSTRAINT uq_mail_delivery_connection_idempotency DO NOTHING")
                .bind(id).bind(agent).bind(connection).bind(&mail.sender).bind(json!(mail.to)).bind(json!(mail.cc)).bind(json!(mail.bcc))
                .bind(&mail.subject).bind(&mail.body).bind(&mail.html).bind(&mail.key).bind(&fingerprint).bind(&message_id)
                .bind(VERSION).bind(&mime).bind(&binding).bind(reviewer).bind(kind).bind(&metadata).bind(owner).execute(&mut **tx).await.map_err(|_|STORAGE)?;
            (inserted.rows_affected() == 1).then_some((id, message_id, mime, binding))
        };
        drop(mail.attachments);
        let (id, message_id, mime, binding) = if let Some(new) = inserted {
            new
        } else {
            // A conflicting claim needs a fresh statement to see the winner.
            let stored: (Uuid, String, Vec<u8>, String) = sqlx::query_as(
                "SELECT id,rfc_message_id,raw_message,mcp_recovery_binding FROM public.mail_outbound_deliveries
                 WHERE agent_id=$1 AND connection_id=$2 AND idempotency_key=$3 AND payload_fingerprint=$4
                 AND sender_address=$5 AND approver_user_id=$6 AND mcp_recovery_binding IS NOT NULL
                 AND delivery_kind=$14 AND raw_message IS NOT NULL AND attachment_metadata=$15
                 AND to_addresses=$7 AND cc_addresses=$8 AND bcc_addresses=$9 AND subject=$10 AND body=$11
                 AND html_body IS NOT DISTINCT FROM $12 AND ai_disclosure_version=$13
                 AND ($16::uuid IS NULL OR id=$16) FOR UPDATE")
                .bind(agent).bind(connection).bind(&mail.key).bind(&fingerprint).bind(&mail.sender).bind(reviewer)
                .bind(json!(mail.to)).bind(json!(mail.cc)).bind(json!(mail.bcc)).bind(&mail.subject).bind(&mail.body).bind(&mail.html).bind(VERSION)
                .bind(kind).bind(&metadata).bind(expected).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENY)?;
            if sign(stored.0, &stored.1, &stored.2)? != stored.3 {
                return Err(DENY);
            }
            stored
        };
        let mut rendered = json!({"subject":mail.subject,"to":mail.to,"cc":mail.cc,"bcc":mail.bcc,"body":mail.body,"html_body":mail.html});
        if metadata.as_array().is_some_and(|files| !files.is_empty()) {
            rendered["attachments"] = metadata;
        }
        Ok(Self {
            id,
            delegate,
            message_id,
            mime: Bytes::from(mime),
            binding,
            args: args.clone(),
            attachment_work,
            rendered,
            sender: mail.sender,
            recipients: mail.recipients,
        })
    }

    pub(super) async fn claim(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        id: Uuid,
    ) -> Result<(), InferenceError> {
        let changed=sqlx::query("UPDATE public.mail_outbound_deliveries SET status='submitting',updated_at=clock_timestamp()
          WHERE id=$1 AND authorization_id=$2 AND status='claimed' AND mcp_recovery_binding=$3")
        .bind(self.id).bind(id).bind(&self.binding).execute(&mut **tx).await.map_err(|_|STORAGE)?;
        if changed.rows_affected() != 1 {
            return Err(DENY);
        }
        Ok(())
    }

    pub(super) async fn send(
        self,
        pool: &PgPool,
        settings: imap::Settings,
    ) -> Result<Value, InferenceError> {
        let (status, code, accepted, rejected, detail) =
            match smtp::submit(settings, self.sender, self.recipients, self.mime).await {
                Submission::Accepted { accepted, rejected } => (
                    "sent",
                    Some(250i32),
                    accepted,
                    rejected,
                    "Accepted by the SMTP submission server",
                ),
                Submission::Rejected(code) => (
                    "error",
                    Some(i32::from(code)),
                    0,
                    0,
                    "The SMTP server rejected the message",
                ),
                Submission::UnsupportedUtf8 => (
                    "error",
                    None,
                    0,
                    0,
                    "The SMTP server does not advertise SMTPUTF8",
                ),
                Submission::Uncertain => (
                    "uncertain",
                    None,
                    0,
                    0,
                    "SMTP submission outcome is uncertain. Do not retry.",
                ),
            };
        let changed=sqlx::query("UPDATE public.mail_outbound_deliveries SET status=$2,smtp_response_code=$3,
            accepted_recipients=$4,rejected_recipients=$5,sent_at=CASE WHEN $2='sent' THEN now() END,updated_at=now()
            WHERE id=$1 AND status='submitting' AND mcp_recovery_binding=$6")
            .bind(self.id).bind(status).bind(code).bind(accepted).bind(rejected).bind(&self.binding)
            .execute(pool).await.map_err(|_|STORAGE)?;
        if changed.rows_affected() != 1 {
            return Err(DENY);
        }
        Ok(
            json!({"delivery_id":self.id,"status":status,"message_id":self.message_id,"accepted_recipients":accepted,
            "rejected_recipients":rejected,"disclosure_version":VERSION,"detail":detail}),
        )
    }
}

/// Only this owner may use the immutable payload after transaction commit.
/// A retry can read an existing terminal state, never resubmit a lost reply.
pub(crate) struct Direct(Dispatch);
enum Dispatch {
    Replay(Value),
    Submit(Box<Delivery>, imap::Settings),
}
impl Direct {
    pub(crate) async fn execute(self, pool: &PgPool) -> Option<Value> {
        match self.0 {
            Dispatch::Replay(value) => Some(value),
            Dispatch::Submit(delivery, settings) => {
                let pool = pool.clone();
                tokio::spawn(async move { delivery.send(&pool, settings).await })
                    .await
                    .ok()?
                    .ok()
            }
        }
    }
}

impl Plan {
    pub(crate) async fn direct(
        &self,
        tx: &mut Transaction<'_, Postgres>,
    ) -> Result<Option<Direct>, InferenceError> {
        let Some(mail) = &self.delivery else {
            return Ok(None);
        };
        if self.approve_change {
            return Err(DENY);
        }
        let smtp = self.smtp.clone().ok_or(DENY)?;
        let changed=sqlx::query("UPDATE public.mail_outbound_deliveries SET status='submitting',updated_at=clock_timestamp()
          WHERE id=$1 AND authorization_id IS NULL AND status='claimed' AND mcp_recovery_binding=$2")
            .bind(mail.id).bind(&mail.binding).execute(&mut **tx).await.map_err(|_|STORAGE)?;
        if changed.rows_affected() == 1 {
            return Ok(Some(Direct(Dispatch::Submit(mail.clone(), smtp))));
        }
        let (status,accepted,rejected):(String,i32,i32)=sqlx::query_as(
            "SELECT CASE WHEN status='submitting' THEN 'uncertain' ELSE status END,accepted_recipients,rejected_recipients
             FROM public.mail_outbound_deliveries WHERE id=$1 AND authorization_id IS NULL
             AND status IN ('submitting','sent','error','uncertain') AND mcp_recovery_binding=$2")
            .bind(mail.id).bind(&mail.binding).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENY)?;
        Ok(Some(Direct(Dispatch::Replay(
            json!({"delivery_id":mail.id,"message_id":mail.message_id,
            "accepted_recipients":accepted,"rejected_recipients":rejected,"status":status,
            "disclosure_version":VERSION,"detail":"Existing idempotent Mail receipt"}),
        ))))
    }
}

pub(crate) struct Archive {
    settings: imap::Settings,
    allowed: Vec<String>,
    mime: Bytes,
    message_id: String,
}
impl Plan {
    pub(crate) fn archive(&self) -> Option<Archive> {
        let mail = self.delivery.as_ref()?;
        Some(Archive {
            settings: self.settings.clone(),
            allowed: self.allowed.clone(),
            mime: mail.mime.clone(),
            message_id: mail.message_id.clone(),
        })
    }
}
impl Archive {
    pub(crate) fn needed(result: &Value) -> bool {
        result["status"] == "sent" && result["detail"] == "Accepted by the SMTP submission server"
    }
    pub(crate) async fn save(self, mut result: Value) -> Value {
        let archived = imap::search::save(self.settings, self.allowed, self.message_id, self.mime)
            .await
            .is_ok();
        result["detail"] = if archived {
            json!("Accepted by the SMTP submission server. Sent copy verified.")
        } else {
            json!("Accepted by the SMTP submission server. Sent copy unavailable.")
        };
        result
    }
}
