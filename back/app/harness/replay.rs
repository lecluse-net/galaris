//! The durable prefix that a native tool loop must consume before opening new work.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Read};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::task_loop::Call;
use galaris_llm::inference_recovery::Binding;

#[derive(Deserialize)]
pub(crate) struct Startup {
    attempt_id: String,
    size: u64,
}

#[derive(Deserialize)]
pub(crate) struct Replay {
    slots: Vec<Slot>,
    policies: BTreeMap<String, Policy>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Policy {
    Read,
    Idempotent,
    NonIdempotent,
}

#[derive(Deserialize)]
struct Slot {
    id: String,
    attempt_id: String,
    receipts: Vec<SavedReceipt>,
}

#[derive(Deserialize)]
struct SavedReceipt {
    call_id: String,
    name: String,
    arguments: Map<String, Value>,
    operation_id: String,
    policy: Policy,
}

pub(crate) fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, ch)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)
            }
        })
}

impl Startup {
    pub(crate) fn read(
        &self,
        input: &mut impl BufRead,
        request_limit: usize,
        tool_limit: usize,
    ) -> Result<Replay, &'static str> {
        if self.size >= 1 << 30 || !uuid(&self.attempt_id) {
            return Err("invalid replay journal header");
        }
        let mut bytes = Vec::new();
        input
            .take(self.size)
            .read_to_end(&mut bytes)
            .map_err(|_| "invalid replay journal")?;
        if bytes.len() as u64 != self.size {
            return Err("short replay journal");
        }
        let replay: Replay =
            serde_json::from_slice(&bytes).map_err(|_| "invalid replay journal")?;
        replay.validate(request_limit, tool_limit)?;
        Ok(replay)
    }

    pub(crate) fn binding(&self, replay: &Replay, index: usize) -> Binding {
        match replay.slots.get(index) {
            Some(slot) => Binding::Saved {
                new_lease: slot.attempt_id != self.attempt_id,
                tail: index + 1 == replay.slots.len(),
                tool_receipts: !slot.receipts.is_empty(),
            },
            None => Binding::New,
        }
    }
}

impl Replay {
    pub(crate) fn read_only(&self, name: &str) -> Option<bool> {
        self.policy(name).map(|policy| policy == Policy::Read)
    }

    fn validate(&self, request_limit: usize, tool_limit: usize) -> Result<(), &'static str> {
        let mut slots = BTreeSet::new();
        let mut calls = BTreeSet::new();
        let mut operations = BTreeSet::new();
        if self.slots.len() > request_limit {
            return Err("saved model budget exceeded");
        }
        for slot in &self.slots {
            if !uuid(&slot.id) || !uuid(&slot.attempt_id) || !slots.insert(&slot.id) {
                return Err("invalid saved inference identity");
            }
            for receipt in &slot.receipts {
                if receipt.call_id.is_empty()
                    || receipt.call_id.len() > 128
                    || !calls.insert(&receipt.call_id)
                    || calls.len() > tool_limit
                    || !uuid(&receipt.operation_id)
                    || !operations.insert(&receipt.operation_id)
                    || self.policy(&receipt.name) != Some(receipt.policy)
                {
                    return Err("invalid saved tool identity or policy");
                }
            }
        }
        Ok(())
    }

    fn policy(&self, name: &str) -> Option<Policy> {
        self.policies.get(name).copied()
    }

    pub(crate) fn validate_turn(
        &self,
        index: usize,
        calls: &[Call<'_>],
    ) -> Result<(), &'static str> {
        let Some(slot) = self.slots.get(index) else {
            return Ok(());
        };
        // A later saved inference proves this earlier slot already closed.
        // Only the last slot may be interrupted between two tool receipts.
        if calls.len() < slot.receipts.len()
            || (index + 1 < self.slots.len() && calls.len() != slot.receipts.len())
            || calls.iter().zip(&slot.receipts).any(|(call, receipt)| {
                call.identity != receipt.call_id
                    || call.name != receipt.name
                    || call.arguments.as_object() != Some(&receipt.arguments)
            })
        {
            return Err("a provider turn differs from its saved tool operations");
        }
        Ok(())
    }

    pub(crate) fn inference(&self, index: usize) -> Option<&str> {
        self.slots.get(index).map(|slot| slot.id.as_str())
    }

    pub(crate) fn operation(&self, index: usize, receipt: usize) -> Option<&str> {
        Some(&self.slots.get(index)?.receipts.get(receipt)?.operation_id)
    }

    pub(crate) fn ended(&self, index: usize) -> bool {
        index + 1 >= self.slots.len()
    }
}
