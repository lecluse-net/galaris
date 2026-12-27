//! A search receipt names a message but grants no access to its body.
use super::*;
use crate::app::services::native_capabilities::mail::{Account, processing};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(PartialEq, Eq, FromRow)]
pub(in crate::bridge::mail) struct Receipt {
    pub id: Uuid,
    pub authorization_generation: i32,
    pub authorization_id: Option<Uuid>,
    pub configuration_fingerprint: String,
    pub dispatched: bool,
    pub admitted: bool,
    pub work_id: Option<Uuid>,
    pub(super) authorized: bool,
    pub(super) status: String,
    pub(super) sender_address: String,
    pub(super) subject: String,
    pub(super) message_id: Option<String>,
    pub(super) origin: Option<Value>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Grant {
    pub(super) pending: bool,
    pub(super) receipt: Receipt,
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
        load_origin: bool,
        observation: Option<&imap::Settings>,
    ) -> Result<Self, InferenceError> {
        let policy = processing(tx, account).await?;
        // A direct reference can be the first observation of this message.
        // Never recreate a revoked receipt during approval or revalidation.
        if let Some(settings) = observation {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM public.mail_inbound_receipts
                   WHERE connection_id=$1 AND message_ref=$2 AND NOT (
                     status='received' AND configuration_fingerprint IS NULL AND authorized_at IS NULL
                     AND authorization_id IS NULL AND read_at IS NULL AND content IS NULL))",
            ).bind(account.id).bind(&request.reference).fetch_one(&mut **tx).await
                .map_err(|_| InferenceError::Storage)?;
            if !exists {
                let mailbox = imap::search::mailbox(&request.reference)
                    .map_err(|_| InferenceError::Forbidden)?;
                let header = imap::search::header(settings.clone(), mailbox, &request.reference)
                    .await
                    .map_err(|_| InferenceError::Forbidden)?;
                record_headers(
                    tx,
                    account.id,
                    agent,
                    Some(fingerprint),
                    &Value::Array(vec![header]),
                )
                .await
                .map_err(|_| InferenceError::Storage)?;
            }
        }
        // Only a reply or forward can consume previously read content. Use
        // the locked receipt itself to validate that content's provenance.
        let receipt = sqlx::query_as::<_, Receipt>(
            "SELECT id,authorization_generation,authorization_id,configuration_fingerprint,
            dispatch_requested AS dispatched, admitted_at IS NOT NULL AS admitted,work_id,
            authorized_at IS NOT NULL AS authorized,status,sender_address,subject,summary->>'message_id' AS message_id,
            CASE WHEN $5 AND authorized_at IS NOT NULL AND read_at IS NOT NULL
                AND content->>'ref'=message_ref AND content->>'message_id' IS NOT DISTINCT FROM summary->>'message_id'
                AND content->>'from_address'=sender_address AND content->>'subject'=subject
                AND content->>'body_start'='0' AND jsonb_typeof(content->'body')='string'
                THEN content END AS origin
            FROM public.mail_inbound_receipts WHERE agent_id=$1 AND connection_id=$2 AND message_ref=$3
            AND configuration_fingerprint=$4
            AND summary->>'ref'=message_ref AND summary->>'from_address'=sender_address
            AND summary->>'subject'=subject AND status IN ('received','authorized','admitted')
            FOR UPDATE",
        )
        .bind(agent)
        .bind(account.id)
        .bind(&request.reference)
        .bind(fingerprint)
        .bind(load_origin)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
        let known = if receipt.authorized {
            false
        } else {
            if receipt.status != "received" {
                return Err(InferenceError::Forbidden);
            }
            crate::app::contact::is_known_mail_contact(tx, agent, &receipt.sender_address)
                .await
                .map_err(|_| InferenceError::Storage)?
        };
        Ok(Self {
            pending: !receipt.authorized && !policy.allows(known),
            receipt,
            request,
            known,
        })
    }
    pub(super) async fn read(&self, settings: imap::Settings) -> Option<Value> {
        let result = imap::search::read(settings, self.request.clone())
            .await
            .ok()?;
        self.matches(&result).then_some(result)
    }

    pub(super) fn matches(&self, result: &Value) -> bool {
        result["from_address"] == self.receipt.sender_address
            && result["subject"] == self.receipt.subject
            && result["message_id"].as_str() == self.receipt.message_id.as_deref()
            && result["ref"] == self.request.reference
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
        .bind(&self.receipt.configuration_fingerprint)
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

impl Plan {
    // Called only after checking the exact same account and credentials again.
    // A header receipt is never a grant to fetch the body or dispatch a Work.
    pub(crate) async fn record(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        page: &Value,
    ) -> Result<(), sqlx::Error> {
        if let Some(body) = &self.body {
            return body.record(tx, page).await;
        }
        if self.mutation.is_some() {
            return crate::bridge::mail::personal::cache::invalidate(tx, self.account, false).await;
        }
        if self.shared {
            return Ok(());
        }
        if self.search.is_some()
            && !page["messages"].as_array().is_some_and(Vec::is_empty)
            && page["mailbox"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("INBOX"))
        {
            record_headers(
                tx,
                self.account,
                self.agent,
                self.consent.as_deref(),
                &page["messages"],
            )
            .await?;
        }
        Ok(())
    }
}

async fn record_headers(
    tx: &mut Transaction<'_, Postgres>,
    account: i32,
    agent: i32,
    fingerprint: Option<&str>,
    messages: &Value,
) -> Result<(), sqlx::Error> {
    // Legacy header-only receipts have no fingerprint until first use.
    // Establish one only on a fresh IMAP observation of the same identity.
    let inserted = sqlx::query("INSERT INTO public.mail_inbound_receipts AS previous
      (id,connection_id,agent_id,agent_label,message_ref,sender_address,subject,summary,
       known_contact,dispatch_requested,status,waiting_contexts,configuration_fingerprint)
      SELECT gen_random_uuid(),$1,a.id,btrim(concat_ws(' ',a.first_name,a.last_name)),
          item->>'ref',item->>'from_address',item->>'subject',item,false,false,'received','[]'::jsonb,$4
        FROM public.agents a CROSS JOIN jsonb_array_elements($3::jsonb) item WHERE a.id=$2
          AND length(item->>'ref')<=2048 AND length(item->>'from_address')<=320
      ON CONFLICT ON CONSTRAINT uq_mail_inbound_connection_ref DO UPDATE
        SET configuration_fingerprint=excluded.configuration_fingerprint, updated_at=now()
        WHERE previous.agent_id=excluded.agent_id AND previous.status='received'
          AND previous.configuration_fingerprint IS NULL AND excluded.configuration_fingerprint IS NOT NULL
          AND previous.authorized_at IS NULL
          AND previous.authorization_id IS NULL AND previous.read_at IS NULL AND previous.content IS NULL
          AND previous.sender_address=excluded.sender_address AND previous.subject=excluded.subject
          AND previous.summary->>'ref'=excluded.message_ref
          AND previous.summary->>'from_address'=excluded.sender_address
          AND previous.summary->>'subject'=excluded.subject
          AND previous.summary->'message_id'=excluded.summary->'message_id'
          AND previous.summary->'to_addresses'=excluded.summary->'to_addresses'
          AND previous.summary->'date'=excluded.summary->'date'")
      .bind(account)
      .bind(agent)
      .bind(messages)
      .bind(fingerprint)
      .execute(&mut **tx)
      .await?;
    if inserted.rows_affected() > 0 {
        crate::bridge::mail::personal::cache::invalidate(tx, account, false).await?;
    }
    Ok(())
}
