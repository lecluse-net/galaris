//! An admitted, immutable, short-lived selection. Never serialize secrets or
//! return a provider response without comparing a fresh, authorized selection.
use super::{administration, imap, indexed};
use crate::{
    app::{
        connection::runtime,
        inference::contracts::InferenceError,
        messenger::mail_tools::{Change, Permit, Read},
    },
    core::crypto::Encryption,
};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
mod approval;
mod outbound;
pub(crate) use outbound::{Archive, Direct};
pub(super) use outbound::{Attachment, Message, attachment_limit};
#[cfg(test)]
#[path = "tests/support/agent/fixture.rs"]
pub(crate) mod fixture;
mod read;
pub(super) use read::Receipt as LockedReceipt;
pub(crate) use approval::{Proposal, subscribe as subscribe_approvals};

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
    serve_archive, serve_delivery, serve_edits, serve_flags, serve_mail, serve_outgoing,
    serve_reply, serve_smtp,
};

#[derive(Default)]
struct DeliveryScope {
    work: Option<uuid::Uuid>,
    expected: Option<uuid::Uuid>,
    observe_missing: bool,
}

impl Plan {
    /// Resolve the exact mailbox from the freshly admitted set. Run the usual
    /// selector as well, so an ambiguous alias can never authorize dispatch.
    pub(super) async fn for_admission(
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        account: i32,
        reference: &str,
        id: uuid::Uuid,
    ) -> Result<(i32, LockedReceipt, Value), InferenceError> {
        let permit = Read::Get.admit(tx, agent).await?;
        let selected = permit.account(account)
            .filter(|a| !a.shared && a.email.is_some())
            .ok_or(InferenceError::Forbidden)?;
        let selector = serde_json::json!({
            "service_code":selected.code,"account_email":selected.email,"message_ref":reference,
        });
        let plan = Self::prepare_permitted(
            tx, key, agent, Read::Get, &selector, DeliveryScope::default(), (&permit, None),
        ).await?;
        let grant = plan.body.filter(|grant| {
            plan.account == account && grant.receipt.id == id && grant.receipt.authorized && !grant.pending
        }).ok_or(InferenceError::Forbidden)?;
        // The FOR UPDATE in Grant::admit waits for a concurrent dispatcher
        // and returns the winning Work. Never use the earlier identity read.
        let row = grant.receipt;
        if !matches!(row.status.as_str(),
            "authorized" if !row.admitted && row.work_id.is_none())
            && !matches!(row.status.as_str(), "admitted" if row.admitted && row.dispatched)
        {
            return Err(InferenceError::Forbidden);
        }
        Ok((selected.owner, row, selector))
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
        Self::resolve(
            tx,
            key,
            agent,
            operation,
            args,
            DeliveryScope {
                work,
                expected: None,
                observe_missing: true,
            },
        )
        .await
    }

    /// Repeat admission after I/O. A missing or replaced delivery invalidates
    /// the original request and must never create a new reservation.
    pub(crate) async fn revalidate(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        args: &Value,
    ) -> Result<bool, InferenceError> {
        let scope = DeliveryScope {
            work: self.delivery.as_ref().and_then(|d| d.attachment_work),
            expected: self.delivery.as_ref().map(|d| d.id),
            observe_missing: false,
        };
        let current = Self::resolve(tx, key, agent, self.operation, args, scope).await?;
        Ok(current == *self)
    }

    async fn resolve(
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        operation: Read,
        args: &Value,
        scope: DeliveryScope,
    ) -> Result<Self, InferenceError> {
        let (permit, origin) = if matches!(operation, Read::Change(Change::Reply | Change::Forward)) {
            operation.admit_with_origin(tx, agent).await?
        } else {
            (operation.admit(tx, agent).await?, None)
        };
        Self::prepare_permitted(
            tx, key, agent, operation, args, scope, (&permit, origin.as_ref()),
        ).await
    }

    async fn prepare_permitted(
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        operation: Read,
        args: &Value,
        scope: DeliveryScope,
        (permit, origin): (&Permit, Option<&Permit>),
    ) -> Result<Self, InferenceError> {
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
            use crate::app::connection::resources::{Reader, mail_folder_candidates, require};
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
                let candidates = mail_folder_candidates(
                    tx,
                    Reader::Agent(agent),
                    selected.id,
                    &folder,
                    write,
                )
                .await
                .map_err(|_| InferenceError::Storage)?;
                if candidates.is_empty() {
                    return Err(InferenceError::Forbidden);
                }
                inherited = Some((folder, candidates));
            }
        }
        let related = matches!(operation, Read::Change(Change::Reply | Change::Forward));
        let with_consent = related || matches!(operation, Read::Search | Read::Get | Read::Process);
        let (values, protocol, tool) = runtime::mail_values(
            tx, selected.id, agent, selected.shared, selected.service, &selected.code, with_consent,
        )
        .await
        .map_err(|_| InferenceError::Storage)?
        .ok_or(InferenceError::Forbidden)?;
        let params = values
            .consent_parameters(key)
            .ok_or(InferenceError::Forbidden)?;
        if !indexed::valid_account(&params, &protocol, &values) {
            return Err(InferenceError::Forbidden);
        }
        let email_key = protocol["param_map"]["email_address"]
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
        let settings = administration::configuration(&protocol, &values, Some(key))
            .map_err(|_| InferenceError::Forbidden)?;
        let allowed =
            indexed::allowed_mailboxes(&params, &protocol).ok_or(InferenceError::Forbidden)?;
        let configuration = key.authenticate(
            b"galaris-mail-read-v1:",
            &serde_json::to_vec(&(&selected.code, &protocol, &values.schema, &params))
                .map_err(|_| InferenceError::Storage)?,
        );
        let consent = tool.and_then(|tool| indexed::consent(key, tool, params.clone()));
        let options = protocol["settings"]
            .as_object()
            .filter(|s| !s.is_empty())
            .map(|_| &protocol["settings"])
            .unwrap_or(&params);
        let shared_body = if selected.shared && operation == Read::Get {
            if !crate::app::messenger::mail_tools::processing(tx, selected)
                .await?
                .allows(false)
            {
                return Err(InferenceError::Forbidden);
            }
            let request = imap::search::Body::browser(
                filters.clone(),
                options,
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
            let request = imap::search::Body::new(
                filters.clone(),
                options,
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
                    false,
                    scope.observe_missing.then_some(&settings),
                )
                .await?,
            )
        } else {
            None
        };
        let mut source = if related {
            // A send grant never implies access to the original. Include
            // shared inbox aliases in the independent mail_get selector.
            let readable = origin.ok_or(InferenceError::Forbidden)?.select(&serde_json::json!({
                "service_code":selected.code,"account_email":selected.email,
            }))?;
            if readable.id != selected.id {
                return Err(InferenceError::Forbidden);
            }
            let quote =
                operation == Read::Change(Change::Forward) && filters["include_original"] != false;
            Some(Box::new(
                Box::pin(outbound::Origin::admit(
                    tx,
                    agent,
                    selected,
                    consent.as_deref().ok_or(InferenceError::Forbidden)?,
                    &filters,
                    options,
                    &allowed,
                    quote,
                    &settings,
                    &scope,
                ))
                .await?,
            ))
        } else {
            None
        };
        let smtp = if related || matches!(operation, Read::Status | Read::Change(Change::Send)) {
            Some(
                administration::smtp_configuration(&protocol, &values, key)
                    .map_err(|_| InferenceError::Forbidden)?,
            )
        } else {
            None
        };
        let delivery = if related || operation == Read::Change(Change::Send) {
            let approver = protocol["param_map"]["approver_user_id"]
                .as_str()
                .unwrap_or("approver_user_id");
            Some(Box::new(
                Box::pin(outbound::Delivery::freeze(
                    tx,
                    key,
                    agent,
                    selected,
                    args,
                    filters.clone(),
                    email,
                    configuration,
                    &params[approver],
                    operation,
                    source.as_deref_mut(),
                    scope,
                    options,
                ))
                .await?,
            ))
        } else {
            None
        };
        let mutation = if let Read::Change(op) = operation
            && delivery.is_none()
        {
            let trash = protocol["settings"]["trash_mailbox"]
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
        source.verify()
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
        let result = edit.execute(self.settings, self.allowed)
            .await
            .map_err(|_| InferenceError::Unavailable("Mail operation not confirmed."))?;
        if let Ok(mut db) = pool.acquire().await {
            let _ = super::personal::cache::invalidate(&mut db, self.account, false).await;
        }
        Ok(result)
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
