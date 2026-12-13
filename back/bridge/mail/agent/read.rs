//! A search receipt names a message but grants no access to its body.
use super::*;
use crate::app::services::native_capabilities::mail::{Account, processing};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, FromRow)]
pub(super) struct Receipt {
    pub(super) id: Uuid,
    pub(super) authorization_generation: i32,
    pub(super) configuration_fingerprint: Option<String>,
    pub(super) authorized: bool,
    pub(super) status: String,
    pub(super) sender_address: String,
    pub(super) subject: String,
    pub(super) message_id: Option<String>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Grant {
    pub(super) pending: bool,
    pub(super) receipt: Receipt,
    pub(super) fingerprint: String,
    pub(super) known: bool,
    pub(super) request: imap::search::Body,
}

impl Grant {
    pub(super) async fn admit(
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        account: &Account,
        fingerprint: &str,
        request: imap::search::Body,
    ) -> Result<Self, InferenceError> {
        let policy = processing(tx, account).await?;
        let receipt=sqlx::query_as::<_,Receipt>("SELECT id,authorization_generation,configuration_fingerprint,
            authorized_at IS NOT NULL AS authorized,status,sender_address,subject,summary->>'message_id' AS message_id
            FROM public.mail_inbound_receipts WHERE agent_id=$1 AND connection_id=$2 AND message_ref=$3
            AND summary->>'ref'=message_ref AND summary->>'from_address'=sender_address
            AND summary->>'subject'=subject AND status IN ('received','authorized','admitted') FOR UPDATE")
            .bind(agent).bind(account.id).bind(&request.reference)
            .fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
        if receipt.configuration_fingerprint.as_deref() != Some(fingerprint) {
            return Err(InferenceError::Forbidden);
        }
        let known = if receipt.authorized {
            false
        } else {
            if receipt.status != "received" {
                return Err(InferenceError::Forbidden);
            }
            let known =
                crate::app::contact::is_known_mail_contact(tx, agent, &receipt.sender_address)
                    .await
                    .map_err(|_| InferenceError::Storage)?;
            known
        };
        Ok(Self {
            pending: !receipt.authorized && !policy.allows(known),
            receipt,
            request,
            fingerprint: fingerprint.to_owned(),
            known,
        })
    }
    pub(super) async fn read(&self, settings: imap::Settings) -> Option<Value> {
        let result = imap::search::read(settings, self.request.clone())
            .await
            .ok()?;
        (result["from_address"] == self.receipt.sender_address
            && result["subject"] == self.receipt.subject
            && result["message_id"].as_str() == self.receipt.message_id.as_deref()
            && result["ref"] == self.request.reference)
            .then_some(result)
    }
    pub(super) async fn record(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        result: &Value,
    ) -> Result<(), sqlx::Error> {
        let changed = sqlx::query(
            "UPDATE public.mail_inbound_receipts SET
            known_contact=CASE WHEN authorized_at IS NULL THEN $4 ELSE known_contact END,
            authorized_at=COALESCE(authorized_at,now()),
            status=CASE WHEN status='received' THEN 'authorized' ELSE status END,
            content=CASE WHEN ($3::jsonb->>'body_start')::int=0 AND
               ($3::jsonb->>'body_end')::int>=COALESCE((content->>'body_end')::int,0)
               THEN $3 ELSE content END,
            read_at=now(),updated_at=now()
            WHERE id=$1 AND configuration_fingerprint=$2 AND authorization_generation=$5",
        )
        .bind(self.receipt.id)
        .bind(&self.fingerprint)
        .bind(result)
        .bind(self.known)
        .bind(self.receipt.authorization_generation)
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }
}
