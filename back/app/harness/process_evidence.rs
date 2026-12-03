//! Only a settled launch in the current governed Chat turn is proof of admission.

use serde_json::Value;

use crate::replay::uuid;

pub(crate) const LAUNCH: &str = "process_start_conversation";

const NO_RECEIPT: &str = "No successful Process launch receipt has been observed in this run. \
Past assistant messages and previous runs do not prove a new launch. \
If the current user requests a launch or relaunch, call `process_start_conversation` \
and obtain its receipt before confirming. A replay of the same call in this turn \
is idempotent. Otherwise answer the actual question or clarify an ambiguous target; \
do not launch anything solely because this evidence note is present.";

#[derive(Default)]
pub(crate) struct ProcessEvidence {
    admitted: Vec<String>,
}

impl ProcessEvidence {
    pub(crate) fn record(&mut self, content: &str, success: bool) {
        if !success {
            return;
        }
        let Ok(payload) = serde_json::from_str::<Value>(content) else {
            return;
        };
        let decoded;
        let payload = if payload.as_object().is_some_and(|fields| {
            fields.len() == 2
                && fields.contains_key("result")
                && fields.contains_key("argument_warning")
        }) {
            let result = &payload["result"];
            if let Some(text) = result.as_str() {
                decoded = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
                &decoded
            } else {
                result
            }
        } else {
            &payload
        };
        // A preparation can allocate a WAITING Process with a run_id. That
        // is not a launch receipt. Only the launch API's typed response or a
        // canonical replay of the current admission proves the effect.
        if !(payload["status"] == "already_linked"
            || (payload["tool"].is_string()
                && payload["workflow_id"].is_string()
                && payload["tracking_message"].is_string()
                && payload["deduplicated"].is_boolean()))
        {
            return;
        }
        if let Some(id) = payload["run_id"].as_str().filter(|id| uuid(id))
            && !self.admitted.iter().any(|known| known == id)
        {
            self.admitted.push(id.to_owned());
        }
    }

    pub(crate) fn append_to(&self, base: &str) -> String {
        let evidence = if self.admitted.is_empty() {
            NO_RECEIPT.to_owned()
        } else {
            format!(
                "Successful Process launch receipts observed in this run: {}. \
                 These prove admission only; inspect current state before claiming progress or completion.",
                self.admitted.join(", ")
            )
        };
        format!("{base}\n\n# Current turn execution evidence\n\n{evidence}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_settled_launch_or_deduplicated_replay_proves_admission() {
        let past = "a0c60000-0000-0000-0000-000000000001";
        let draft = "a0c60000-0000-0000-0000-000000000002";
        let new = "a0c60000-0000-0000-0000-000000000003";
        let mut evidence = ProcessEvidence::default();
        evidence.record(
            &json!({"run_id":past,"status":"already_linked"}).to_string(),
            false,
        );
        evidence.record(
            &json!({"run_id":draft,"status":"collecting","run_status":"waiting"}).to_string(),
            true,
        );
        assert!(evidence.append_to("Rules").contains(NO_RECEIPT));

        let admitted = json!({"run_id":new, "status":"queued", "tool":"process", "workflow_id":"synthetic",
                              "tracking_message":"queued", "deduplicated":false});
        evidence.record(
            &json!({"result":admitted.to_string(), "argument_warning":"provided name normalized"})
                .to_string(),
            true,
        );
        evidence.record(
            &json!({"run_id":new,"status":"already_linked"}).to_string(),
            true,
        );
        let instructions = evidence.append_to("Rules");
        assert_eq!(instructions.matches(new).count(), 1);
        assert!(!instructions.contains(draft) && !instructions.contains(past));
        assert!(instructions.starts_with("Rules\n\n# Current turn execution evidence"));
        assert!(instructions.contains("prove admission only"));
    }
}
