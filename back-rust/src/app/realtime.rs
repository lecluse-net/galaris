//! Compose resource-owned authorization policies for the shared transport.
use crate::core::websocket::Registry;

mod llm_call;
pub(crate) use llm_call::notify_llm_call;

pub(crate) static POLICIES: Registry = Registry {
    rooms: &[
        super::chat::realtime::ROOM,
        super::document::realtime::ROOM,
        super::dream::ROOM,
        super::work::realtime::ROOM,
    ],
    events: &[
        super::chat::realtime::EVENTS,
        super::document::realtime::EVENTS,
        super::memory::realtime::EVENTS,
        super::process::realtime::EVENTS,
        super::voice::history_notice::EVENTS,
        super::work::realtime::EVENTS,
        llm_call::EVENTS,
    ],
    // Accept the existing client's full subscription vocabulary. No subject
    // without an installed policy can deliver a resource notice.
    other_subjects: &[
        "goal",
        "goal_settings",
        "goal_runtime",
    ],
};
