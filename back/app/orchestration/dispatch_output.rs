use serde_json::Map;

use crate::app::dispatch::{DispatchChoices, DispatchMode};
use crate::app::inference::{
    contracts::{InferenceError, Output},
    structured_output::{StructuredMode, StructuredOutputSpec},
};

pub(crate) fn output(choices: &DispatchChoices) -> Result<Output, InferenceError> {
    let (contract, mode) = match choices.mode() {
        DispatchMode::Work => ("galaris.dispatcher.active/v5", StructuredMode::Tool),
        DispatchMode::PeerConversation => (
            "galaris.dispatcher.conversation/v2",
            StructuredMode::Prompted,
        ),
    };
    let spec = StructuredOutputSpec::specification(contract, mode, Map::new())?;
    Ok(Output::Registered { spec })
}
