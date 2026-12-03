//! Socket envelope and current-role gate for owning resource projections.

use galaris_authorize::role_privileges::effective_codes;
use galaris_database::{Error, PgConnection, query};
use serde_json::{Value, json};
use std::{collections::HashMap, future::Future, pin::Pin};

use crate::{Peer, SocketHub, Validity};

pub(crate) const CHANNEL: &str = "galaris_document_update";
const DOCUMENT_READ: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

/// The application composition injects a resource's ACL and public projection.
pub type ResourceEventProjection =
    for<'a> fn(
        &'a mut PgConnection,
        i32,
        &'a [String],
        &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<Value>, Error>> + Send + 'a>>;
pub type DocumentEventProjection = ResourceEventProjection;

impl SocketHub {
    pub(crate) async fn emit_document_wakeup(
        &self,
        project: DocumentEventProjection,
        document: Option<String>,
    ) {
        let event = match document.as_deref() {
            Some(document) if canonical_uuid(document) => "document.update",
            Some(_) => return,
            None => "document.invalidate",
        };
        self.emit_resource_wakeup(event, DOCUMENT_READ, project, document.as_deref())
            .await;
    }

    pub(crate) async fn emit_resource_wakeup(
        &self,
        event: &'static str,
        required: &[&str],
        project: ResourceEventProjection,
        id: Option<&str>,
    ) {
        let mut valid = HashMap::new();
        let mut projected = HashMap::new();
        for socket in self.io.sockets() {
            let Some(peer) = Peer::from_socket(&socket) else {
                continue;
            };
            if !peer.interests().wants(event, true) {
                continue;
            }
            match self.check_once(&peer, &mut valid).await {
                Validity::Invalid => {
                    let _ = socket.disconnect();
                    continue;
                }
                Validity::Unavailable => continue,
                Validity::Valid => {}
            }

            let active_role = (peer.identity.user_id, peer.identity.role_id);
            let data = if let Some(data) = projected.get(&active_role) {
                data
            } else {
                let data = self
                    .resource_event_for(required, project, id, active_role)
                    .await
                    .ok()
                    .flatten();
                projected.entry(active_role).or_insert(data)
            };
            let interests = peer.interests();
            if let Some(data) = data
                && interests.wants(event, true)
            {
                let _ = socket.emit(event, &json!({"data":data}));
            }
        }
    }

    async fn resource_event_for(
        &self,
        required: &[&str],
        project: ResourceEventProjection,
        id: Option<&str>,
        (user_id, role_id): (i32, Option<i32>),
    ) -> Result<Option<Value>, Error> {
        let mut snapshot = self.state.pool.begin().await?;
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *snapshot)
            .await?;
        let codes = effective_codes(&mut snapshot, user_id, role_id).await?;
        if !codes.iter().any(|code| required.contains(&code.as_str())) {
            return Ok(None);
        }
        let data = match id {
            Some(id) => project(&mut snapshot, user_id, &codes, id).await?,
            // LISTEN has no durable event history. Wake existing views after a
            // disconnect only with the anonymous legacy invalidation.
            None => Some(json!({})),
        };
        snapshot.commit().await?;
        Ok(data)
    }
}

pub(crate) fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, value)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                value == b'-'
            } else {
                value.is_ascii_digit() || matches!(value, b'a'..=b'f')
            }
        })
}
