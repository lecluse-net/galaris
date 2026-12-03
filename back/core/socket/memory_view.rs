//! Memory access changes are advisory invalidations, not resource updates.

use galaris_authorize::role_privileges::effective_codes;
use serde_json::json;
use std::collections::HashMap;

use crate::{Peer, SocketHub, Validity};

pub(crate) const CHANNEL: &str = "galaris_memory_invalidation";
const EVENT: &str = "memory.invalidate";

impl SocketHub {
    pub(crate) async fn emit_memory_invalidation(&self) {
        let mut valid = HashMap::new();
        let mut permissions = HashMap::new();
        for socket in self.io.sockets() {
            let Some(peer) = Peer::from_socket(&socket) else {
                continue;
            };
            if !peer.interests().wants(EVENT, true) {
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
            let allowed = if let Some(allowed) = permissions.get(&active_role) {
                *allowed
            } else {
                let allowed = match self.state.pool.acquire().await {
                    Ok(mut connection) => {
                        effective_codes(&mut connection, active_role.0, active_role.1)
                            .await
                            .is_ok_and(|codes| {
                                codes.iter().any(|code| {
                                    matches!(
                                        code.as_str(),
                                        "MEMORY_ACCESS" | "MEMORY_EDIT" | "MEMORY_ADMIN"
                                    )
                                })
                            })
                    }
                    Err(_) => false,
                };
                permissions.insert(active_role, allowed);
                allowed
            };
            // Same payload for all recipients, including legacy clients. Never
            // include which object or historical audience changed.
            let interests = peer.interests();
            if allowed && interests.wants(EVENT, true) {
                let _ = socket.emit(EVENT, &json!({"data": {}}));
            }
        }
    }
}
