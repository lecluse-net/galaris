//! Transitions for the native effect journal.
//!
//! The caller must commit each change under the active domain lease. In
//! particular it must persist `Started` before invoking a tool and verify
//! authorization at invocation. A recovery decision cannot authorize a dispatch.

use std::{collections::HashSet, error::Error, fmt};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

const FORMAT: &str = "galaris.rig-effects/v1";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EffectPolicy {
    Read,
    Idempotent,
    #[default]
    NonIdempotent,
}

impl EffectPolicy {
    fn replayable(self) -> bool {
        matches!(self, Self::Read | Self::Idempotent)
    }
}

/// Provider call IDs can repeat after a new model response, so the turn
/// identity and operation ID are part of the durable call identity.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EffectCall {
    pub operation_id: Uuid,
    pub turn_id: Uuid,
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments: Map<String, Value>,
    #[serde(default)]
    pub policy: EffectPolicy,
}

impl EffectCall {
    fn valid(&self) -> bool {
        !self.operation_id.is_nil()
            && !self.turn_id.is_nil()
            && !self.tool_call_id.trim().is_empty()
            && !self.tool_name.trim().is_empty()
    }

    fn provider_identity(&self) -> (Uuid, &str) {
        (self.turn_id, &self.tool_call_id)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum EffectStatus {
    Prepared { approval_request_id: Option<Uuid> },
    Started { approval_request_id: Option<Uuid> },
    OutcomeUnknown { approval_request_id: Option<Uuid> },
    WaitingForAuthorization { request_id: Uuid },
    Completed {
        receipt: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_request_id: Option<Uuid>,
    },
    Rejected {
        receipt: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval_request_id: Option<Uuid>,
    },
}

impl EffectStatus {
    // Earlier v1 terminal records have only the receipt. Never infer an
    // authorization from its contents, which can include untrusted tool data.
    fn authorization(&self) -> Option<Uuid> {
        match self {
            Self::WaitingForAuthorization { request_id } => Some(*request_id),
            Self::Prepared {
                approval_request_id,
            }
            | Self::Started {
                approval_request_id,
            }
            | Self::OutcomeUnknown {
                approval_request_id,
            }
            | Self::Completed {
                approval_request_id, ..
            }
            | Self::Rejected {
                approval_request_id, ..
            } => *approval_request_id,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    call: EffectCall,
    #[serde(flatten)]
    state: EffectStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffectError {
    InvalidJournal,
    UnsupportedVersion,
    WrongRun,
    InvalidIdentity,
    IdentityChanged,
    MissingEffect,
    InvalidTransition,
}

impl fmt::Display for EffectError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidJournal => "Invalid effect journal.",
            Self::UnsupportedVersion => "Unsupported effect journal version.",
            Self::WrongRun => "The effect journal belongs to another run.",
            Self::InvalidIdentity => "Invalid tool call identity.",
            Self::IdentityChanged => "The tool call identity or arguments have changed.",
            Self::MissingEffect => "This tool call is absent from the journal.",
            Self::InvalidTransition => {
                "This transition is invalid for the current tool call state."
            }
        })
    }
}

impl Error for EffectError {}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Recovery<'a> {
    Prepare,
    Ready { approval_request_id: Option<Uuid> },
    WaitForAuthorization { request_id: Uuid },
    RetryReplayable,
    Reconcile,
    ReuseReceipt { receipt: &'a Value, success: bool },
}

pub(crate) enum Receipt {
    Returned(Value),
    #[cfg_attr(not(test), expect(dead_code, reason = "Reconciliation proofs are exercised only by recovery tests"))]
    Reconciled { operation_id: Uuid, value: Value },
}

/// Logical-run journal. Attempt replacement does not reset its operation IDs.
#[derive(Clone, Serialize)]
pub(crate) struct EffectJournal {
    format: &'static str,
    run_id: Uuid,
    effects: Vec<Record>,
}

impl EffectJournal {
    pub(crate) fn new(run_id: Uuid) -> Result<Self, EffectError> {
        if run_id.is_nil() {
            return Err(EffectError::InvalidIdentity);
        }
        Ok(Self {
            format: FORMAT,
            run_id,
            effects: Vec::new(),
        })
    }

    pub(crate) fn read(value: Value, expected_run: Uuid) -> Result<Self, EffectError> {
        if value["format"] != FORMAT {
            return Err(EffectError::UnsupportedVersion);
        }
        #[derive(Deserialize)]
        struct StoredJournal {
            run_id: Uuid,
            effects: Vec<Record>,
        }
        let StoredJournal { run_id, effects } =
            serde_json::from_value(value).map_err(|_| EffectError::InvalidJournal)?;
        if expected_run.is_nil() || run_id != expected_run {
            return Err(EffectError::WrongRun);
        }
        let mut operations = HashSet::new();
        let mut calls = HashSet::new();
        let mut authorizations = HashSet::new();
        for record in &effects {
            if !record.call.valid()
                || record
                    .state
                    .authorization()
                    .is_some_and(|id| id.is_nil() || !authorizations.insert(id))
                || !operations.insert(record.call.operation_id)
                || !calls.insert(record.call.provider_identity())
            {
                return Err(EffectError::InvalidJournal);
            }
        }
        Ok(Self {
            format: FORMAT,
            run_id,
            effects,
        })
    }

    pub(crate) fn operation_ids(&self) -> impl ExactSizeIterator<Item = Uuid> + '_ {
        self.effects.iter().map(|record| record.call.operation_id)
    }

    /// Old v1 terminal records can lack this field. The owner must separately
    /// verify the domain receipt against the original request in that case.
    pub(crate) fn authorization_request(
        &self,
        call: &EffectCall,
    ) -> Result<Option<Uuid>, EffectError> {
        Ok(self.record(call)?.state.authorization())
    }

    pub(crate) fn calls(&self) -> impl ExactSizeIterator<Item = &EffectCall> {
        self.effects.iter().map(|record| &record.call)
    }

    pub(super) fn run_id(&self) -> Uuid {
        self.run_id
    }

    pub(super) fn awaiting_authorization(&self) -> bool {
        self.effects
            .iter()
            .any(|record| matches!(record.state, EffectStatus::WaitingForAuthorization { .. }))
    }

    pub(super) fn settled(&self) -> bool {
        self.effects.iter().all(|record| {
            matches!(
                record.state,
                EffectStatus::Completed { .. } | EffectStatus::Rejected { .. }
            )
        })
    }

    pub(crate) fn recovery(&self, call: &EffectCall) -> Result<Recovery<'_>, EffectError> {
        let Some(index) = self.position(call)? else {
            return Ok(Recovery::Prepare);
        };
        Ok(match &self.effects[index].state {
            EffectStatus::Prepared {
                approval_request_id,
            } => Recovery::Ready {
                approval_request_id: *approval_request_id,
            },
            EffectStatus::Started {
                approval_request_id,
            }
            | EffectStatus::OutcomeUnknown {
                approval_request_id,
            } => {
                if call.policy.replayable() && approval_request_id.is_none() {
                    Recovery::RetryReplayable
                } else {
                    Recovery::Reconcile
                }
            }
            EffectStatus::WaitingForAuthorization { request_id } => {
                Recovery::WaitForAuthorization {
                    request_id: *request_id,
                }
            }
            EffectStatus::Completed { receipt, .. } => Recovery::ReuseReceipt {
                receipt,
                success: true,
            },
            EffectStatus::Rejected { receipt, .. } => Recovery::ReuseReceipt {
                receipt,
                success: false,
            },
        })
    }

    pub(crate) fn operation_id(&self, turn_id: Uuid, provider_call_id: &str) -> Option<Uuid> {
        self.effects
            .iter()
            .find(|record| record.call.provider_identity() == (turn_id, provider_call_id))
            .map(|record| record.call.operation_id)
    }

    pub(crate) fn prepare(&mut self, call: EffectCall) -> Result<(), EffectError> {
        match self.recovery(&call)? {
            Recovery::Prepare => self.effects.push(Record {
                call,
                state: EffectStatus::Prepared {
                    approval_request_id: None,
                },
            }),
            Recovery::Ready { .. } => {}
            _ => return Err(EffectError::InvalidTransition),
        }
        Ok(())
    }

    /// Record a denial requiring external authorization before any dispatch.
    pub(crate) fn defer_authorization(
        &mut self,
        call: &EffectCall,
        request_id: Uuid,
    ) -> Result<(), EffectError> {
        if request_id.is_nil() {
            return Err(EffectError::InvalidIdentity);
        }
        let state = match self.recovery(call)? {
            Recovery::Ready {
                approval_request_id: None,
            } => {
                if self
                    .effects
                    .iter()
                    .any(|record| record.state.authorization() == Some(request_id))
                {
                    return Err(EffectError::IdentityChanged);
                }
                EffectStatus::WaitingForAuthorization { request_id }
            }
            Recovery::WaitForAuthorization {
                request_id: recorded,
            } if recorded == request_id => {
                return Ok(());
            }
            _ => return Err(EffectError::InvalidTransition),
        };
        self.store(call, state)
    }

    /// The caller resolves the external authorization before recording approval.
    pub(crate) fn approve(
        &mut self,
        call: &EffectCall,
        request_id: Uuid,
    ) -> Result<(), EffectError> {
        match self.recovery(call)? {
            Recovery::Ready {
                approval_request_id: Some(recorded),
            }
            | Recovery::WaitForAuthorization {
                request_id: recorded,
            } if recorded == request_id => self.store(
                call,
                EffectStatus::Prepared {
                    approval_request_id: Some(request_id),
                },
            ),
            _ => Err(EffectError::InvalidTransition),
        }
    }

    /// Persist before dispatch. An uncertain call cannot pass this transition.
    pub(crate) fn start(&mut self, call: &EffectCall) -> Result<(), EffectError> {
        let Recovery::Ready {
            approval_request_id,
        } = self.recovery(call)?
        else {
            return Err(EffectError::InvalidTransition);
        };
        self.store(
            call,
            EffectStatus::Started {
                approval_request_id,
            },
        )
    }

    /// Reopen only an explicitly replayable call. The caller must recheck the
    /// current tool policy and obtain a fresh lease before this transition.
    #[cfg(test)]
    pub(crate) fn retry_replayable(
        &mut self,
        call: &EffectCall,
        current_policy: EffectPolicy,
    ) -> Result<(), EffectError> {
        if current_policy != call.policy || self.recovery(call)? != Recovery::RetryReplayable {
            return Err(EffectError::InvalidTransition);
        }
        self.store(
            call,
            EffectStatus::Started {
                approval_request_id: None,
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn record_uncertain(&mut self, call: &EffectCall) -> Result<(), EffectError> {
        let approval_request_id = match self.record(call)?.state {
            EffectStatus::Started {
                approval_request_id,
            }
            | EffectStatus::OutcomeUnknown {
                approval_request_id,
            } => approval_request_id,
            _ => return Err(EffectError::InvalidTransition),
        };
        self.store(
            call,
            EffectStatus::OutcomeUnknown {
                approval_request_id,
            },
        )
    }

    /// A caller may reopen the original operation after obtaining the effect
    /// owner's durable proof that it was never dispatched.
    #[cfg(test)]
    pub(crate) fn reopen_undispatched(
        &mut self,
        call: &EffectCall,
        confirmed_operation_id: Uuid,
    ) -> Result<(), EffectError> {
        if confirmed_operation_id != call.operation_id {
            return Err(EffectError::IdentityChanged);
        }
        let approval_request_id = match self.record(call)?.state {
            EffectStatus::Started {
                approval_request_id,
            }
            | EffectStatus::OutcomeUnknown {
                approval_request_id,
            } => approval_request_id,
            _ => return Err(EffectError::InvalidTransition),
        };
        self.store(
            call,
            EffectStatus::Prepared {
                approval_request_id,
            },
        )
    }

    /// A returned result belongs to the active invocation. Recovery from an
    /// uncertain state requires verified evidence for the original operation.
    pub(crate) fn complete(
        &mut self,
        call: &EffectCall,
        proof: Receipt,
    ) -> Result<(), EffectError> {
        let state = &self.record(call)?.state;
        if let Receipt::Reconciled { operation_id, .. } = &proof
            && *operation_id != call.operation_id
        {
            return Err(EffectError::IdentityChanged);
        }
        let receipt = match (state, proof) {
            (
                EffectStatus::Started { .. },
                Receipt::Returned(value) | Receipt::Reconciled { value, .. },
            )
            | (EffectStatus::OutcomeUnknown { .. }, Receipt::Reconciled { value, .. }) => value,
            (
                EffectStatus::Completed { receipt, .. },
                Receipt::Returned(value) | Receipt::Reconciled { value, .. },
            ) if *receipt == value => return Ok(()),
            _ => return Err(EffectError::InvalidTransition),
        };
        let approval_request_id = state.authorization();
        self.store(
            call,
            EffectStatus::Completed {
                receipt,
                approval_request_id,
            },
        )
    }

    /// A rejection records proof that no invocation was accepted. An effect
    /// with an uncertain outcome requires a receipt and cannot be rejected here.
    pub(crate) fn reject_before_dispatch(
        &mut self,
        call: &EffectCall,
        authorization_request: Option<Uuid>,
        receipt: Value,
    ) -> Result<(), EffectError> {
        match self.record(call)?.state {
            EffectStatus::WaitingForAuthorization { request_id }
                if authorization_request == Some(request_id) => {}
            EffectStatus::Prepared {
                approval_request_id,
            } if authorization_request == approval_request_id => {}
            EffectStatus::Rejected {
                approval_request_id,
                receipt: ref stored,
            } if approval_request_id == authorization_request && *stored == receipt => return Ok(()),
            _ => return Err(EffectError::InvalidTransition),
        }
        self.store(
            call,
            EffectStatus::Rejected {
                receipt,
                approval_request_id: authorization_request,
            },
        )
    }

    fn position(&self, call: &EffectCall) -> Result<Option<usize>, EffectError> {
        if !call.valid() {
            return Err(EffectError::InvalidIdentity);
        }
        for (index, record) in self.effects.iter().enumerate() {
            let existing = &record.call;
            if existing.operation_id == call.operation_id
                || existing.provider_identity() == call.provider_identity()
            {
                return (existing == call)
                    .then_some(Some(index))
                    .ok_or(EffectError::IdentityChanged);
            }
        }
        Ok(None)
    }

    fn record(&self, call: &EffectCall) -> Result<&Record, EffectError> {
        self.position(call)?
            .map(|index| &self.effects[index])
            .ok_or(EffectError::MissingEffect)
    }

    fn store(&mut self, call: &EffectCall, state: EffectStatus) -> Result<(), EffectError> {
        let index = self.position(call)?.ok_or(EffectError::MissingEffect)?;
        self.effects[index].state = state;
        Ok(())
    }
}
