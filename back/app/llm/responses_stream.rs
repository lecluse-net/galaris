use std::collections::BTreeMap;

use serde_json::{Value, json};

/// Restore the missing suffix when a provider sends arguments in a done event.
#[derive(Default)]
pub(crate) struct FunctionArguments {
    arguments: BTreeMap<String, String>,
    inserted: u64,
}

impl FunctionArguments {
    pub(crate) fn complete(&mut self, event: &mut Value) -> Result<Option<Value>, &'static str> {
        let item = &event["item"];
        let event_type = event["type"].as_str().unwrap_or_default();
        let id = event["item_id"].as_str().or_else(|| item["id"].as_str());
        match event_type {
            "response.output_item.added" if item["type"] == "function_call" => {
                if let Some(id) = id {
                    self.arguments.insert(
                        id.to_owned(),
                        item["arguments"].as_str().unwrap_or_default().to_owned(),
                    );
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(arguments) = id.and_then(|id| self.arguments.get_mut(id)) {
                    arguments.push_str(event["delta"].as_str().unwrap_or_default());
                }
            }
            "response.completed" | "response.incomplete" | "response.failed" | "error" => {
                self.arguments.clear();
            }
            _ => {}
        }
        let final_arguments = match event_type {
            "response.function_call_arguments.done" => event["arguments"].as_str(),
            "response.output_item.done" if item["type"] == "function_call" => {
                item["arguments"].as_str()
            }
            _ => None,
        };
        let sequence = event["sequence_number"].as_u64();
        let mut extra = None;
        if let Some((id, final_arguments)) = id.zip(final_arguments)
            && let Some(emitted) = self.arguments.get_mut(id)
        {
            let suffix = final_arguments
                .strip_prefix(emitted.as_str())
                .ok_or("Responses function arguments disagree with their streamed prefix")?;
            if !suffix.is_empty() {
                extra = Some(json!({
                    "type":"response.function_call_arguments.delta",
                    "item_id":id, "output_index":event["output_index"].as_u64().unwrap_or(0),
                    "delta":suffix, "sequence_number":sequence.unwrap_or(0).saturating_add(self.inserted),
                }));
                self.inserted += 1;
                emitted.push_str(suffix);
            }
        }
        if self.inserted != 0
            && let Some(sequence) = sequence
        {
            event["sequence_number"] = json!(sequence.saturating_add(self.inserted));
        }
        Ok(extra)
    }
}
