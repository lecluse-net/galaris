use crate::modules::Module;

mod decisions;

pub(crate) use decisions::{
    DecisionError, DecisionEvidence, DecisionFailure, decide, decision_endpoint,
};

pub(crate) const MODULE: Module = Module::new("bridge.openrouter");
