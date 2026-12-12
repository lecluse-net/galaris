//! Provider function fragments stay private until their declared name,
//! call identity, complete JSON arguments and final event agree.
use super::{ProviderError, Value, bounded_id, invalid};
use crate::app::llm::rig::ToolTurn;
use std::collections::HashSet;

pub(super) struct Function {
    name: String,
    call: String,
    arguments: String,
    sealed: bool,
    schema: Option<std::sync::Arc<jsonschema::Validator>>,
}

impl Function {
    // The provider may only finish the argument string in a snapshot.
    // Rig reconstructs it for the model. Delta-only HTTP readers also need
    // the missing suffix, after the enclosing event passes validation.
    pub(super) fn suffix(&self, event: &Value) -> Option<Value> {
        if self.sealed {
            return None;
        }
        let (value, item_id) = match event["type"].as_str()? {
            "response.function_call_arguments.done" => (event, &event["item_id"]),
            "response.output_item.done" => (&event["item"], &event["item"]["id"]),
            _ => return None,
        };
        let suffix = value["arguments"].as_str()?.strip_prefix(&self.arguments)?;
        if suffix.is_empty() {
            return None;
        }
        Some(
            serde_json::json!({"type":"response.function_call_arguments.delta",
            "output_index":event["output_index"],"delta":suffix,
            "item_id":item_id}),
        )
    }

    pub(super) fn finish_item(&mut self, item: &Value) -> Result<(), ProviderError> {
        if !self.sealed {
            self.fragment(item, true)?
        }
        Ok(())
    }
    pub(super) fn new(
        item: &Value,
        turn: Option<&ToolTurn>,
        seen: &mut HashSet<String>,
    ) -> Result<Self, ProviderError> {
        let denied = || invalid("Unexpected Responses function proposal");
        let turn = turn
            .filter(|turn| turn.preserve_client_history)
            .ok_or_else(denied)?;
        let name = item["name"].as_str().ok_or_else(denied)?;
        let call = bounded_id(&item["call_id"])
            .filter(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
            .ok_or_else(denied)?;
        if !turn
            .definitions
            .iter()
            .any(|(candidate, _, _)| candidate == name)
            || turn
                .selected
                .as_ref()
                .is_some_and(|selected| selected != name)
            || seen.len() >= 128
            || turn.client_parallel == Some(false) && !seen.is_empty()
            || !seen.insert(call.to_owned())
        {
            return Err(denied());
        }
        let arguments = item["arguments"].as_str().ok_or_else(denied)?.to_owned();
        Ok(Self {
            name: name.to_owned(),
            call: call.to_owned(),
            arguments,
            sealed: false,
            schema: turn.client_schemas.get(name).cloned(),
        })
    }

    pub(super) fn fragment(&mut self, event: &Value, done: bool) -> Result<(), ProviderError> {
        let invalid_fragment = || invalid("Responses function arguments changed");
        if self.sealed
            || event.get("name").is_some_and(|name| name != &self.name)
            || event.get("call_id").is_some_and(|call| call != &self.call)
        {
            return Err(invalid_fragment());
        }
        if done {
            let complete = event["arguments"].as_str().ok_or_else(invalid_fragment)?;
            let arguments =
                serde_json::from_str::<Value>(complete).map_err(|_| invalid_fragment())?;
            if !complete.starts_with(&self.arguments)
                || !arguments.is_object()
                || self
                    .schema
                    .as_ref()
                    .is_some_and(|schema| !schema.is_valid(&arguments))
            {
                return Err(invalid_fragment());
            }
            self.arguments = complete.to_owned();
            self.sealed = true;
        } else {
            self.arguments
                .push_str(event["delta"].as_str().ok_or_else(invalid_fragment)?);
        }
        Ok(())
    }

    pub(super) fn matches(&self, item: &Value) -> bool {
        self.sealed
            && item["name"] == self.name
            && item["call_id"] == self.call
            && item["arguments"] == self.arguments
            && item.get("status").is_none_or(|v| v == "completed")
    }
}
