use crate::app::tools::{State, Tool};

use crate::app::tools::{action, read};

pub(crate) const CALENDAR: &[Tool] = &[
    read(
        "calendar_list",
        "List calendars. Use the returned id as calendar_id. For private reminders select your active personal=true agenda with writable and actions_enabled. Check its timezone. Delegated calendars run for their owner.",
    ),
    read(
        "calendar_events",
        "List bounded occurrences and report whether the local result is complete.",
    ),
    read(
        "calendar_is_available",
        "Check whether the requested window conflicts with calendar events.",
    ),
    read(
        "calendar_find_free_slots",
        "Find available intervals in a bounded window.",
    ),
    Tool {
        name: "calendar_create_event",
        description: "Create an event without invitations. Use zoned start/end and positive reminder_minutes_before for advance notice. Check next_reminder_at (UTC, null if no future alarm scheduled). This schedules a Work or linked Process, it does not confirm delivery. Reuse uid on retries.",
        default: State::Enabled,
        conversation: true,
    },
    action(
        "calendar_update_event",
        "Update an event or recurrence scope at its current revision. Check next_reminder_at for the next scheduled alarm in UTC. clear_reminder removes alarms, not separate actions or the event itself.",
        true,
    ),
    action(
        "calendar_delete_event",
        "Delete an event or cancel a recurrence scope at its current revision.",
        true,
    ),
    read(
        "calendar_event_get",
        "Read an event and its revision from the local replica.",
    ),
    read(
        "calendar_actions",
        "Read scheduled agent actions for an event.",
    ),
    action(
        "calendar_action_set",
        "Schedule a distinct follow-up or preparation on an event. Check calendar_actions first. Use negative offset_minutes before start, e.g. -1440 for 24 hours. Check next_trigger_at (UTC, null if none scheduled for this action). To change or stop it, use action_id, expected_revision and the desired active flag.",
        true,
    ),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    List,
    Events,
    Availability,
    Slots,
    Detail,
    Actions,
    Create,
    Update,
    Delete,
    Action,
}

impl Operation {
    pub(crate) const ALL: [Self; 10] = [
        Self::List,
        Self::Events,
        Self::Availability,
        Self::Slots,
        Self::Detail,
        Self::Actions,
        Self::Create,
        Self::Update,
        Self::Delete,
        Self::Action,
    ];
    pub(crate) fn change(self) -> Option<Change> {
        match self {
            Self::Update => Some(Change::Update),
            Self::Delete => Some(Change::Delete),
            Self::Action => Some(Change::Action),
            _ => None,
        }
    }
    pub(crate) fn tool(self) -> &'static Tool {
        &CALENDAR[match self {
            Self::List => 0,
            Self::Events => 1,
            Self::Availability => 2,
            Self::Slots => 3,
            Self::Detail => 7,
            Self::Actions => 8,
            Self::Create => 4,
            Self::Update => 5,
            Self::Delete => 6,
            Self::Action => 9,
        }]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Change {
    Create,
    Action,
    Update,
    Delete,
}
impl Change {
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Create => Operation::Create.tool(),
            Self::Action => &CALENDAR[9],
            Self::Update => &CALENDAR[5],
            Self::Delete => &CALENDAR[6],
        }
    }
}
