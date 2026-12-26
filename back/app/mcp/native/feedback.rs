//! Render model-facing corrections from a sealed refusal. Keep the receipt
//! itself unchanged for authorization, replay and incident classification.
use super::*;
use crate::app::mcp::arguments;

impl ToolReceipt {
    pub(crate) fn model_text(&self, schema: Option<&Value>) -> String {
        if self.rejected
            && let Some(message) = self.content.as_str()
        {
            if let Some(hint) = self.correction(message, schema) {
                return hint;
            }
        }
        self.content
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| self.content.to_string())
    }

    fn correction(&self, message: &str, schema: Option<&Value>) -> Option<String> {
        let name = self.call.tool_name.as_str();
        let args = &self.call.arguments;
        let issue = || schema.and_then(|schema| arguments::issue(schema, args));
        if message == PROJECT_REJECTED
            && name == "project_create"
            && !["project_id", "parent_id"]
                .iter()
                .any(|key| args.get(*key).is_some_and(|v| !v.is_null()))
        {
            return Some(arguments::argument_hint(name, args));
        }
        if message == approval::TARGET_REFUSED {
            let hint = issue().or_else(|| arguments::discovery(name).map(str::to_owned))?;
            return Some(format!(
                "Request rejected before execution. {hint} Only use available tools and the authorized target and account. Do not repeat this request unchanged."
            ));
        }
        if matches!(message, READ_UNAVAILABLE | PROJECT_REJECTED) {
            let hint = arguments::discovery(name)?;
            return Some(format!(
                "{message} If available, use these tools to check the reference. {hint}"
            ));
        }
        let generic = matches!(
            message,
            INVALID_TOOL_ARGUMENTS
                | "Invalid directory arguments."
                | "Invalid Document request."
                | "Invalid tool arguments."
        );
        if !generic && !approval::is_invalid_message(&self.binding, message) {
            return None;
        }
        if let Some(hint) = issue() {
            return Some(format!(
                "Invalid tool arguments. {hint} Correct the input before trying again."
            ));
        }
        if generic
            || (name == "file_create" && args.get("path").is_some_and(|path| path == "file://"))
        {
            return Some(format!(
                "Invalid tool arguments. {}",
                arguments::argument_hint(name, args)
            ));
        }
        None
    }
}
