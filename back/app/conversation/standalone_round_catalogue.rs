//! Reconcile the live Service catalogue with the owners mounted by this worker.
//! An Enabled definition without a matching owner is an incomplete projection,
//! never the same thing as a disabled or deliberately unavailable tool.

use galaris_database::Error;
use galaris_messenger::standalone_room_write::Target;
use galaris_services::{
    conversation_catalog::{
        LocalReadKind, LocalReadOffer, LocalReadScope, LocalRuntime, UnmountedReason,
        project_local_reads,
    },
    function_policy::{Source, State},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Tx;
use crate::agent_directory_tools as directory;

pub(super) enum Projection {
    Busy,
    Incomplete,
    Ready(Surface),
}

pub(super) struct Surface {
    pub documentation: Option<LocalReadOffer>,
    pub tasks: Vec<LocalReadOffer>,
    pub directory: Vec<directory::Offer>,
    pub messenger: Vec<MessengerOffer>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MessengerKind {
    ListRooms,
    RoomHistory,
    SearchUsers,
}

impl MessengerKind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::ListRooms => "messenger_list_rooms",
            Self::RoomHistory => "messenger_room_history",
            Self::SearchUsers => "messenger_search_users",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "messenger_list_rooms" => Some(Self::ListRooms),
            "messenger_room_history" => Some(Self::RoomHistory),
            "messenger_search_users" => Some(Self::SearchUsers),
            _ => None,
        }
    }

    fn definition(self) -> Value {
        let (description, schema) = match self {
            Self::ListRooms => (
                "List every room accessible through the current Task's exact messaging connection, with canonical and provider identifiers.",
                json!({"type":"object","properties":{},"additionalProperties":false}),
            ),
            Self::RoomHistory => (
                "Return one newest-to-oldest page of room history. Pass next_cursor as cursor to retrieve the next older batch. Attachments remain nested in their message and expose a canonical URI whose scheme is the exact connected Tool code.",
                json!({"type":"object","properties":{"room_id":{"type":"string"},"limit":{"type":"integer","default":20},"cursor":{"anyOf":[{"type":"string"},{"type":"null"}],"default":null}},"required":["room_id"],"additionalProperties":false}),
            ),
            Self::SearchUsers => (
                "List or search contacts across every enabled messaging channel. Internal Chat searches all platform agents and active users, even without prior contact, by name, agent code or role, email or exact address. Empty query lists the directory. Returns human/agent type and exact user identifiers and Service codes. Discovery does not grant permission to send messages.",
                json!({"type":"object","properties":{"query":{"type":"string","default":""}},"additionalProperties":false}),
            ),
        };
        json!({"name":self.name(),"description":description,"inputSchema":schema})
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MessengerBinding {
    pub scope: LocalReadScope,
    service_id: i32,
    connection_id: i32,
    pub kind: MessengerKind,
    policy_source: Source,
}

impl MessengerBinding {
    pub(super) fn owner_scope(
        &self,
        target: &Target,
    ) -> Option<galaris_messenger::conversation_tools::Scope> {
        (self.scope == scope(target)
            && self.service_id == target.service
            && self.connection_id == target.connection)
            .then(|| galaris_messenger::conversation_tools::Scope {
                agent_id: target.agent,
                connection_id: target.connection,
                service_id: target.service,
                room_id: target.room.clone(),
            })
    }
}

pub(super) struct MessengerOffer {
    pub binding: MessengerBinding,
    pub definition: Value,
}

pub(super) fn scope(target: &Target) -> LocalReadScope {
    LocalReadScope {
        agent_id: target.agent,
        messenger_connection_id: target.connection,
        room_id: target.room_locator.clone(),
    }
}

pub(super) async fn project(tx: &mut Tx<'_>, target: &Target) -> Result<Projection, Error> {
    let scope = scope(target);
    let Some(catalogue) = project_local_reads(tx, &scope).await? else {
        return Ok(Projection::Busy);
    };
    if catalogue.runtime != LocalRuntime::Ready || !catalogue.unresolved.is_empty() {
        return Ok(Projection::Incomplete);
    }
    let mut surface = Surface {
        documentation: None,
        tasks: Vec::new(),
        directory: Vec::new(),
        messenger: Vec::new(),
    };
    for offer in catalogue.reads {
        match offer.binding.kind {
            LocalReadKind::DocumentationCatalog if surface.documentation.is_none() => {
                surface.documentation = Some(offer)
            }
            LocalReadKind::TaskGet | LocalReadKind::TaskList
                if surface
                    .tasks
                    .last()
                    .is_none_or(|last| last.binding.kind < offer.binding.kind) =>
            {
                surface.tasks.push(offer)
            }
            _ => return Ok(Projection::Incomplete),
        }
    }
    let mut pending_directory = Vec::new();
    for entry in catalogue.unmounted {
        if entry.reason != UnmountedReason::NoReadPort || entry.state != State::Enabled {
            return Ok(Projection::Incomplete);
        }
        if let Some(kind) = MessengerKind::from_name(entry.name) {
            // Only the connection and Service already admitted in this Chat
            // turn can expose these definitions. Never synthesize a remote port.
            if entry.connection_id != target.connection
                || entry.service_id != target.service
                || surface
                    .messenger
                    .iter()
                    .any(|offer| offer.binding.kind == kind)
            {
                return Ok(Projection::Incomplete);
            }
            surface.messenger.push(MessengerOffer {
                definition: kind.definition(),
                binding: MessengerBinding {
                    scope: scope.clone(),
                    service_id: entry.service_id,
                    connection_id: entry.connection_id,
                    kind,
                    policy_source: entry.policy_source,
                },
            });
        } else if directory::Kind::from_name(entry.name).is_some() {
            pending_directory.push(entry);
        } else {
            return Ok(Projection::Incomplete);
        }
    }
    surface
        .messenger
        .sort_by_key(|offer| offer.binding.kind.name());
    if pending_directory.is_empty() {
        return Ok(Projection::Ready(surface));
    }
    let mut offers = match directory::offers(tx, &scope).await? {
        directory::Projection::Missing => return Ok(Projection::Incomplete),
        directory::Projection::Busy => return Ok(Projection::Busy),
        directory::Projection::Offers(offers) => offers,
    };
    offers.sort_by_key(|offer| offer.definition.name);
    if offers.len() != pending_directory.len()
        || offers
            .windows(2)
            .any(|pair| pair[0].definition.name == pair[1].definition.name)
        || pending_directory.iter().any(|entry| {
            !offers.iter().any(|offer| {
                offer.definition.name == entry.name
                    && offer.binding.service_id == entry.service_id
                    && offer.binding.connection_id == entry.connection_id
                    && offer.binding.policy_state == entry.state
                    && offer.binding.policy_source == entry.policy_source
            })
        })
    {
        return Ok(Projection::Incomplete);
    }
    surface.directory = offers;
    Ok(Projection::Ready(surface))
}
