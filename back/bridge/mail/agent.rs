//! An admitted, immutable, short-lived selection. Never serialize secrets or
//! return a provider response without comparing a fresh, authorized selection.
use super::{administration, imap, indexed};
use crate::{
    app::{
        connection::runtime::ConnectionValues,
        harness::contracts::InferenceError,
        services::{management_read, native_capabilities::mail::Read},
    },
    core::params::crypto::Encryption,
};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
mod approval;
mod outbound;
use crate::app::services::native_capabilities::mail::Change;
pub(crate) use outbound::{Archive, Direct};
pub(super) use outbound::{Attachment, Message, attachment_limit};
#[cfg(test)]
pub(crate) mod fixture;
mod read;
pub(crate) use approval::Proposal;

#[derive(PartialEq, Eq)]
pub(crate) struct Plan {
    agent: i32,
    account: i32,
    service: i32,
    settings: imap::Settings,
    smtp: Option<imap::Settings>,
    search: Option<imap::search::Query>,
    consent: Option<String>,
    body: Option<read::Grant>,
    shared: bool,
    inherited: Option<(String, Vec<String>)>,
    shared_body: Option<imap::search::Body>,
    mutation: Option<(imap::search::Edit, Value)>,
    delivery: Option<Box<outbound::Delivery>>,
    source: Option<Box<outbound::Origin>>,
    approve_change: bool,
    code: String,
    email: String,
    allowed: Vec<String>,
    configuration: [u8; 32],
    operation: Read,
}
#[cfg(test)]
pub(crate) use super::imap::fixture::{
    serve_archive, serve_delivery, serve_edits, serve_flags, serve_mail, serve_outgoing, serve_smtp,
};

impl Plan {
    pub(super) fn verifies(&self, account: i32, receipt: uuid::Uuid) -> bool {
        self.account == account
            && self.body.as_ref().is_some_and(|grant| {
                grant.receipt.id == receipt && grant.receipt.authorized && !grant.pending
            })
    }

    pub(crate) async fn prepare(
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        operation: Read,
        args: &Value,
    ) -> Result<Self, InferenceError> {
        Self::prepare_in(tx, key, agent, operation, args, None).await
    }
    pub(crate) async fn prepare_in(
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        operation: Read,
        args: &Value,
        work: Option<uuid::Uuid>,
    ) -> Result<Self, InferenceError> {
        let permit = operation.admit(tx, agent).await?;
        let mut filters = args.clone();
        let selected = if matches!(
            operation,
            Read::Search | Read::Get | Read::Process | Read::Change(_)
        ) {
            let map = filters.as_object_mut().ok_or(InferenceError::Forbidden)?;
            permit.select(&serde_json::json!({"service_code":map.remove("service_code"),"account_email":map.remove("account_email")}))?
        } else {
            permit.select(args)?
        };
        let mut inherited = None;
        if selected.shared {
            if args["service_code"].as_str().is_none() || args["account_email"].as_str().is_none() {
                return Err(InferenceError::Forbidden);
            }
            use crate::app::connection::resources::{Reader, require};
            let mut keys = Vec::new();
            match operation {
                Read::Search => keys.push((
                    "mail_folder",
                    filters["mailbox"].as_str().unwrap_or("INBOX").to_owned(),
                )),
                Read::Get | Read::Change(Change::Flags) => {
                    let reference = filters["message_ref"]
                        .as_str()
                        .ok_or(InferenceError::Forbidden)?;
                    let folder =
                        imap::search::mailbox(reference).map_err(|_| InferenceError::Forbidden)?;
                    keys.push(("mail_message", reference.to_owned()));
                    keys.push(("mail_folder", folder));
                }
                _ => return Err(InferenceError::Forbidden),
            }
            let write = operation == Read::Change(Change::Flags);
            if let Err(error) = require(tx, Reader::Agent(agent), selected.id, &keys, write).await {
                if error.status() != axum::http::StatusCode::NOT_FOUND {
                    return Err(InferenceError::Storage);
                }
                let folder = keys.pop().ok_or(InferenceError::Forbidden)?.1;
                // A prefix is only a candidate until LIST confirms the hierarchy separator.
                let candidates=sqlx::query_scalar::<_,String>(
                    "SELECT r.locator FROM connection_resource_shares r JOIN share_effective_access e USING(share_id)
                     WHERE r.connection_id=$1 AND e.agent_id=$2 AND r.resource_kind='mail_folder'
                     AND starts_with($3,r.locator) AND (NOT $4 OR e.can_write) ORDER BY r.locator FOR SHARE OF r,e")
                     .bind(selected.id).bind(agent).bind(&folder).bind(write).fetch_all(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
                if candidates.is_empty() {
                    return Err(InferenceError::Forbidden);
                }
                inherited = Some((folder, candidates));
            }
        }
        let cfg = management_read::connection_configuration(tx, selected.service)
            .await
            .map_err(|_| InferenceError::Storage)?
            .ok_or(InferenceError::Forbidden)?;
        let mut values:ConnectionValues=sqlx::query_as("SELECT s.connection_schema AS schema,s.global_params AS globals,
                       COALESCE((SELECT jsonb_object_agg(p.param_name,p.param_value)
                      FROM public.connection_params p WHERE p.connection_id=c.id),'{}') AS locals
            FROM public.connections c JOIN public.services s ON s.id=c.service_id
            WHERE c.id=$1 AND (c.agent_id=$2 OR ($6 AND c.user_id IS NOT NULL)) AND c.active AND s.id=$3 AND s.code=$4 AND s.mail_config=$5 FOR SHARE OF c,s")
            .bind(selected.id).bind(agent).bind(selected.service).bind(&selected.code).bind(&cfg.mail).bind(selected.shared)
            .fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
        values.schema = cfg.schema;
        let params = values
            .consent_parameters(key)
            .ok_or(InferenceError::Forbidden)?;
        if !indexed::valid_account(&params, &cfg.mail, &values) {
            return Err(InferenceError::Forbidden);
        }
        let email_key = cfg.mail["param_map"]["email_address"]
            .as_str()
            .unwrap_or("email_address");
        let email = params[email_key]
            .as_str()
            .ok_or(InferenceError::Forbidden)?;
        if selected
            .email
            .as_ref()
            .is_none_or(|s| s.to_lowercase() != email.trim().to_lowercase())
        {
            return Err(InferenceError::Forbidden);
        }
        let settings = administration::configuration(&cfg.mail, &values, Some(key))
            .map_err(|_| InferenceError::Forbidden)?;
        let allowed =
            indexed::allowed_mailboxes(&params, &cfg.mail).ok_or(InferenceError::Forbidden)?;
        let configuration = key.authenticate(
            b"galaris-mail-read-v1:",
            &serde_json::to_vec(&(&selected.code, &cfg.mail, &values.schema, &params))
                .map_err(|_| InferenceError::Storage)?,
        );
        let related = matches!(operation, Read::Change(Change::Reply | Change::Forward));
        let consent = if related || matches!(operation, Read::Search | Read::Get | Read::Process) {
            management_read::mail_consent_tool(tx, selected.service)
                .await
                .map_err(|_| InferenceError::Storage)?
                .and_then(|tool| indexed::consent(key, tool, params.clone()))
        } else {
            None
        };
        let shared_body = if selected.shared && operation == Read::Get {
            if !crate::app::services::native_capabilities::mail::processing(tx, selected)
                .await?
                .allows(false)
            {
                return Err(InferenceError::Forbidden);
            }
            let settings = cfg.mail["settings"]
                .as_object()
                .filter(|o| !o.is_empty())
                .map(|_| &cfg.mail["settings"])
                .unwrap_or(&params);
            let request = imap::search::Body::browser(
                filters.clone(),
                settings,
                format!("{}://account/{}/", selected.code, selected.id),
            )
            .map_err(|_| InferenceError::Forbidden)?;
            if !request.allowed(&allowed) {
                return Err(InferenceError::Forbidden);
            }
            Some(request)
        } else {
            None
        };
        let body = if !selected.shared && matches!(operation, Read::Get | Read::Process) {
            if !allowed.is_empty() && !allowed.iter().any(|a| a.eq_ignore_ascii_case("INBOX")) {
                return Err(InferenceError::Forbidden);
            }
            let settings = cfg.mail["settings"]
                .as_object()
                .filter(|s| !s.is_empty())
                .map(|_| &cfg.mail["settings"])
                .unwrap_or(&params);
            let request = imap::search::Body::new(
                filters.clone(),
                settings,
                format!("{}://account/{}/", selected.code, selected.id),
            )
            .map_err(|_| InferenceError::InvalidRequest("Invalid message reference."))?;
            Some(
                read::Grant::admit(
                    tx,
                    agent,
                    selected,
                    consent.as_deref().ok_or(InferenceError::Forbidden)?,
                    request,
                )
                .await?,
            )
        } else {
            None
        };
        let source = if related {
            let quote =
                operation == Read::Change(Change::Forward) && filters["include_original"] != false;
            Some(Box::new(
                Box::pin(outbound::Origin::admit(
                    tx,
                    agent,
                    selected,
                    consent.as_deref().ok_or(InferenceError::Forbidden)?,
                    &filters,
                    &cfg.mail["settings"],
                    &allowed,
                    quote,
                ))
                .await?,
            ))
        } else {
            None
        };
        let smtp = if related || matches!(operation, Read::Status | Read::Change(Change::Send)) {
            Some(
                administration::smtp_configuration(&cfg.mail, &values, key)
                    .map_err(|_| InferenceError::Forbidden)?,
            )
        } else {
            None
        };
        let delivery = if related || operation == Read::Change(Change::Send) {
            let approver = cfg.mail["param_map"]["approver_user_id"]
                .as_str()
                .unwrap_or("approver_user_id");
            Some(Box::new(
                Box::pin(outbound::Delivery::freeze(
                    tx,
                    key,
                    agent,
                    selected.id,
                    args,
                    filters.clone(),
                    email,
                    configuration,
                    &params[approver],
                    operation,
                    source.as_deref(),
                    work,
                    &cfg.mail["settings"],
                ))
                .await?,
            ))
        } else {
            None
        };
        let mutation = if let Read::Change(op) = operation
            && delivery.is_none()
        {
            let trash = cfg.mail["settings"]["trash_mailbox"]
                .as_str()
                .or_else(|| params["trash_mailbox"].as_str());
            let edit = imap::search::Edit::new(filters.clone(), op, &allowed, trash)
                .map_err(|_| InferenceError::InvalidRequest("Invalid Mail operation."))?;
            Some((edit, args.clone()))
        } else {
            None
        };
        Ok(Self {
            source,
            delivery,
            mutation,
            approve_change: selected.approve_change,
            agent,
            account: selected.id,
            service: selected.service,
            settings,
            body,
            shared: selected.shared,
            inherited,
            shared_body,
            consent,
            search: if operation == Read::Search {
                Some(
                    imap::search::Query::parse(filters, &allowed)
                        .map_err(|_| InferenceError::InvalidRequest("Invalid Mail filters."))?,
                )
            } else {
                None
            },
            smtp,
            code: selected.code.clone(),
            email: email.trim().to_owned(),
            allowed,
            configuration,
            operation,
        })
    }

    async fn inherits(&self) -> bool {
        let Some((name, candidates)) = &self.inherited else {
            return true;
        };
        #[cfg(test)]
        let folders =
            imap::discover_with_trust(self.settings.clone(), imap::fixture::trust()).await;
        #[cfg(not(test))]
        let folders = imap::discover(self.settings.clone()).await;
        folders.is_ok_and(|items| {
            items.into_iter().any(|f| {
                f.name == *name
                    && f.selectable
                    && super::personal::ancestors(name, f.delimiter.as_deref())
                        .iter()
                        .any(|(_, p)| candidates.contains(p))
            })
        })
    }

    pub(crate) async fn execute(&self) -> Option<Value> {
        if self.pending()
            || self.operation == Read::Process
            || self.delivery.is_some()
            || !self.inherits().await
        {
            return None;
        }
        if let Some((edit, _)) = &self.mutation {
            return edit
                .clone()
                .execute(self.settings.clone(), self.allowed.clone())
                .await
                .ok();
        }
        if let Some(body) = &self.shared_body {
            return imap::search::read(self.settings.clone(), body.clone())
                .await
                .ok();
        }
        if let Some(body) = &self.body {
            return body.read(self.settings.clone()).await;
        }
        if let Some(q) = &self.search {
            return imap::search::search(self.settings.clone(), q.clone())
                .await
                .ok();
        }
        #[cfg(test)]
        let result = imap::discover_with_trust(self.settings.clone(), imap::fixture::trust())
            .await
            .ok()?;
        #[cfg(not(test))]
        let result = imap::discover(self.settings.clone()).await.ok()?;
        let mut visible = Vec::new();
        for folder in result {
            let mut item = serde_json::to_value(folder).ok()?;
            item.as_object_mut()?.remove("label");
            let name = item["name"].as_str()?;
            if self.allowed.is_empty()
                || self.allowed.iter().any(|s| {
                    s == name
                        || s.eq_ignore_ascii_case("INBOX") && name.eq_ignore_ascii_case("INBOX")
                })
            {
                visible.push(item)
            }
        }
        Some(Value::Array(visible))
    }

    pub(crate) fn requires_source(&self) -> bool {
        self.source.is_some()
    }
    pub(crate) async fn verify_source(&self) -> Result<(), InferenceError> {
        let source = self.source.as_ref().ok_or(InferenceError::Forbidden)?;
        Box::pin(source.verify(self.settings.clone())).await
    }

    pub(crate) async fn claim_edit(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        approval: uuid::Uuid,
    ) -> Result<(), InferenceError> {
        if let Some(delivery) = &self.delivery {
            delivery.claim(tx, approval).await?
        }
        Ok(())
    }

    pub(crate) async fn apply_edit(self, pool: &sqlx::PgPool) -> Result<Value, InferenceError> {
        if !self.approve_change || !self.inherits().await {
            return Err(InferenceError::Forbidden);
        }
        if let Some(delivery) = self.delivery {
            return Box::pin(delivery.send(pool, self.smtp.ok_or(InferenceError::Forbidden)?))
                .await;
        }
        let (edit, _) = self.mutation.ok_or(InferenceError::Forbidden)?;
        edit.execute(self.settings, self.allowed)
            .await
            .map_err(|_| InferenceError::Unavailable("Mail operation not confirmed."))
    }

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
        if self.shared {
            return Ok(());
        }
        if self.search.is_some()
            && page["mailbox"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("INBOX"))
        {
            // Legacy header-only receipts have no fingerprint until first use.
            // Establish one only on a fresh IMAP observation of the same identity.
            sqlx::query("INSERT INTO public.mail_inbound_receipts AS previous
              (id,connection_id,agent_id,agent_label,message_ref,sender_address,subject,summary,
               known_contact,dispatch_requested,status,waiting_contexts,configuration_fingerprint)
              SELECT gen_random_uuid(),$1,a.id,btrim(concat_ws(' ',a.first_name,a.last_name)),
                  item->>'ref',item->>'from_address',item->>'subject',item,false,false,'received','[]'::jsonb,$4
                FROM public.agents a CROSS JOIN jsonb_array_elements($3::jsonb) item WHERE a.id=$2
              ON CONFLICT ON CONSTRAINT uq_mail_inbound_connection_ref DO UPDATE
                SET configuration_fingerprint=excluded.configuration_fingerprint, updated_at=now()
                WHERE previous.agent_id=excluded.agent_id AND previous.status='received'
                  AND previous.configuration_fingerprint IS NULL AND previous.authorized_at IS NULL
                  AND previous.authorization_id IS NULL AND previous.read_at IS NULL AND previous.content IS NULL
                  AND previous.sender_address=excluded.sender_address AND previous.subject=excluded.subject
                  AND previous.summary->>'ref'=excluded.message_ref
                  AND previous.summary->>'from_address'=excluded.sender_address
                  AND previous.summary->>'subject'=excluded.subject
                  AND previous.summary->'message_id'=excluded.summary->'message_id'
                  AND previous.summary->'to_addresses'=excluded.summary->'to_addresses'
                  AND previous.summary->'date'=excluded.summary->'date'")
              .bind(self.account).bind(self.agent).bind(&page["messages"]).bind(&self.consent).execute(&mut **tx).await?;
        }
        Ok(())
    }

    pub(crate) async fn status(&self, folders: Value) -> Option<Value> {
        let items = folders.as_array()?;
        super::smtp::check(self.smtp.clone()?).await.ok()?;
        let mailbox = |role: &str| {
            items
                .iter()
                .find(|f| f["role"] == role)
                .map(|f| f["name"].clone())
        };
        Some(serde_json::json!({
            "service_code": self.code, "email_address": self.email,
            "imap_ok": true, "smtp_ok": true, "mailboxes": items.len(),
            "sent_mailbox": mailbox("sent"), "trash_mailbox": mailbox("trash")
        }))
    }
}
