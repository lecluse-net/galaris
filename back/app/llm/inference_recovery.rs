//! Decide how a restored native loop may open its next inference slot.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProviderState {
    New,
    Unsubmitted,
    Completed,
    Unavailable,
}

pub enum Binding {
    New,
    Saved {
        new_lease: bool,
        tail: bool,
        tool_receipts: bool,
    },
}

#[derive(Deserialize)]
struct Slot {
    kind: String,
    provider_state: ProviderState,
    #[serde(default)]
    new_lease: bool,
    #[serde(default)]
    tail: bool,
    #[serde(default)]
    tool_receipts: bool,
}

impl Slot {
    fn decision(&self) -> &str {
        match self.provider_state {
            ProviderState::New => "start",
            ProviderState::Completed => "replay",
            ProviderState::Unsubmitted if self.new_lease && self.tail && !self.tool_receipts => {
                "start"
            }
            _ => "reject",
        }
    }
}

pub fn negotiate(
    input: &mut impl BufRead,
    output: &mut impl Write,
    binding: Option<Binding>,
) -> Result<(), &'static str> {
    let mut slot: Slot =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid inference slot")?;
    if slot.kind != "inference-slot" {
        return Err("missing inference admission evidence");
    }
    let decision = match (binding, &slot.provider_state) {
        (Some(Binding::New), ProviderState::New) => "start",
        (Some(Binding::New), _) | (Some(Binding::Saved { .. }), ProviderState::New) => "reject",
        (
            Some(Binding::Saved {
                new_lease,
                tail,
                tool_receipts,
            }),
            _,
        ) => {
            slot.new_lease = new_lease;
            slot.tail = tail;
            slot.tool_receipts = tool_receipts;
            slot.decision()
        }
        (None, _) => slot.decision(),
    };
    send(
        output,
        json!({"kind":"inference-admission","decision":decision}),
    )?;
    if decision == "reject" {
        return Err("an earlier provider submission cannot be safely resumed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_tail_without_effects_can_be_rebound() {
        let mut slot = Slot {
            kind: "inference-slot".into(),
            provider_state: ProviderState::Unsubmitted,
            new_lease: true,
            tail: true,
            tool_receipts: false,
        };
        assert_eq!(slot.decision(), "start");
        slot.tool_receipts = true;
        assert_eq!(slot.decision(), "reject");
        slot.tool_receipts = false;
        slot.tail = false;
        assert_eq!(slot.decision(), "reject");
        slot.tail = true;
        slot.new_lease = false;
        assert_eq!(slot.decision(), "reject");
        slot.new_lease = true;
        slot.provider_state = ProviderState::Unavailable;
        assert_eq!(slot.decision(), "reject");
        slot.provider_state = ProviderState::Completed;
        assert_eq!(slot.decision(), "replay");
    }
}
