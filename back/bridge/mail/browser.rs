//! Human File Share reads are independent of autonomous Mail admission.
//! Callers bind the live user and exact account before and after each read.
use super::{
    administration,
    imap::{self, Failure, search},
    indexed,
};
use crate::{
    app::connection::runtime::ManagedMailAccount,
    core::{http::ApiError, params::crypto::Encryption},
};
use axum::http::StatusCode;
use serde_json::{Value, json};

#[derive(PartialEq, Eq)]
pub(crate) struct Account {
    pub(super) settings: imap::Settings,
    pub(super) smtp: imap::Settings,
    pub(super) sender: Option<String>,
    pub(super) allowed: Vec<String>,
    pub(super) limits: Value,
    pub(super) fingerprint: [u8; 32],
    pub(crate) approver: Option<i32>,
}

pub(crate) struct Folder {
    pub name: String,
    pub delimiter: Option<String>,
    pub selectable: bool,
    pub role: Option<&'static str>,
}

pub(crate) fn label(name: &str) -> String {
    imap::display_name(name)
}

pub(super) fn failure(error: Failure) -> ApiError {
    match error {
        Failure::Configuration => {
            ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid Mail resource")
        }
        Failure::Timeout => ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Mail provider timed out"),
        Failure::Unavailable => ApiError::new(StatusCode::BAD_GATEWAY, "Mail provider unavailable"),
    }
}

impl Account {
    pub(crate) fn from_saved(saved: &ManagedMailAccount, key: &Encryption) -> Option<Self> {
        if !saved.active {
            return None;
        }
        Self::configured(saved.service_id, &saved.protocol, &saved.values, key)
    }

    pub(super) fn configured(
        service: i32,
        protocol: &Value,
        values: &crate::app::connection::runtime::ConnectionValues,
        key: &Encryption,
    ) -> Option<Self> {
        let params = values.consent_parameters(key)?;
        if !indexed::valid_account(&params, protocol, values) {
            return None;
        }
        let settings = administration::configuration(protocol, values, Some(key)).ok()?;
        let smtp = administration::smtp_configuration(protocol, values, key).ok()?;
        let name = protocol["param_map"]["email_address"]
            .as_str()
            .unwrap_or("email_address");
        let sender = if values.is_secret(name) {
            None
        } else {
            params[name]
                .as_str()
                .and_then(crate::core::user::normalized_email)
        };
        let allowed = indexed::allowed_mailboxes(&params, protocol)?;
        let source = protocol["settings"]
            .as_object()
            .filter(|o| !o.is_empty())
            .map(|_| &protocol["settings"])
            .unwrap_or(&params);
        let limits = json!({"max_total_attachment_mb": source["max_total_attachment_mb"],
            "max_attachment_mb":source["max_attachment_mb"]});
        let approver_key = protocol["param_map"]["approver_user_id"]
            .as_str()
            .unwrap_or("approver_user_id");
        let approver = params[approver_key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::parse::<i32>)
            .transpose()
            .ok()?;
        let fingerprint = key.authenticate(
            b"galaris-mail-browser-v1:",
            &serde_json::to_vec(&(&service, protocol, &values.schema, &params)).ok()?,
        );
        Some(Self {
            settings,
            smtp,
            sender,
            allowed,
            limits,
            fingerprint,
            approver,
        })
    }

    pub(crate) async fn folders(&self) -> Result<Vec<Folder>, ApiError> {
        #[cfg(test)]
        let result = imap::discover_with_trust(self.settings.clone(), imap::fixture::trust()).await;
        #[cfg(not(test))]
        let result = imap::discover(self.settings.clone()).await;
        Ok(result
            .map_err(failure)?
            .into_iter()
            .filter(|f| {
                self.allowed.is_empty()
                    || self.allowed.iter().any(|s| {
                        s == &f.name
                            || s.eq_ignore_ascii_case("INBOX")
                                && f.name.eq_ignore_ascii_case("INBOX")
                    })
            })
            .map(|f| Folder {
                name: f.name,
                delimiter: f.delimiter,
                selectable: f.selectable,
                role: f.role,
            })
            .collect())
    }

    pub(crate) async fn page(
        &self,
        mailbox: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<Value, ApiError> {
        let query = search::Query::parse(
            json!({"mailbox":mailbox,"limit":limit,"cursor":cursor}),
            &self.allowed,
        )
        .map_err(failure)?;
        search::search(self.settings.clone(), query)
            .await
            .map_err(failure)
    }

    fn body(&self, reference: &str, prefix: &str) -> Result<search::Body, ApiError> {
        let body = search::Body::browser(
            json!({"message_ref":reference,"body_limit":1}),
            &self.limits,
            prefix.to_owned(),
        )
        .map_err(failure)?;
        if !body.allowed(&self.allowed) {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "Mail resource unavailable",
            ));
        }
        Ok(body)
    }

    pub(super) async fn search(&self, filters: Value, previews: bool, previous: Option<Value>) -> Result<Value, ApiError> {
        let query = search::Query::parse(filters, &self.allowed).map_err(failure)?;
        search::sync_page(self.settings.clone(), query, previews, previous)
            .await
            .map_err(failure)
    }

    pub(super) async fn change(
        self,
        mut input: Value,
        action: crate::app::services::native_capabilities::mail::Change,
    ) -> Result<Value, ApiError> {
        let label = input.as_object_mut().and_then(|o|o.remove("label"))
            .map(serde_json::from_value::<(u64, bool)>).transpose().map_err(|_|failure(Failure::Configuration))?;
        let edit = search::Edit::parse(input, action, &self.allowed, None, label).map_err(failure)?;
        edit.execute(self.settings, self.allowed)
            .await
            .map_err(failure)
    }

    pub(super) async fn message(
        &self,
        reference: &str,
        offset: usize,
        id: i32,
    ) -> Result<Value, ApiError> {
        let body = search::Body::browser(
            json!({"message_ref":reference,"body_offset":offset}),
            &self.limits,
            format!("/api/connections/{id}/mail/"),
        )
        .map_err(failure)?;
        if !body.allowed(&self.allowed) {
            return Err(crate::app::connection::resources::unavailable());
        }
        search::read(self.settings.clone(), body.for_webmail())
            .await
            .map_err(failure)
    }

    pub(crate) async fn header(&self, mailbox: &str, reference: &str) -> Result<Value, ApiError> {
        self.body(reference, "")?;
        search::header(self.settings.clone(), mailbox.to_owned(), reference)
            .await
            .map_err(failure)
    }

    pub(crate) async fn parts(&self, reference: &str, prefix: &str) -> Result<Value, ApiError> {
        search::read(self.settings.clone(), self.body(reference, prefix)?)
            .await
            .map_err(failure)
    }

    pub(crate) async fn bytes(
        &self,
        reference: &str,
        part: Option<&str>,
    ) -> Result<Vec<u8>, ApiError> {
        let body = self.body(reference, "")?;
        let part = part.map(str::to_owned);
        search::read_with(
            self.settings.clone(),
            body,
            move |body, _, raw| match part {
                None => Ok(raw),
                Some(part) => body.attachment(&raw, &part, raw.len()),
            },
        )
        .await
        .map_err(failure)
    }
}
