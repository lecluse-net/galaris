//! Sealed results rechecked against their live scope before reuse.
use super::*;
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ToolReceipt {
    pub call: EffectCall,
    pub binding: Binding,
    pub content: Value,
    pub rejected: bool,
    pub approval: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_query: Option<memory_search::Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<[u8; 32]>,
}

impl ToolReceipt {
    pub(crate) fn rejection_code(&self) -> Option<&'static str> {
        if !self.rejected {
            return None;
        }
        match self.content.as_str()? {
            INVALID_TOOL_ARGUMENTS => Some("invalid_arguments"),
            console::INVALID => Some("invalid_arguments"),
            conversation_approval::REFUSED if self.binding.ask => Some("permission_denied"),
            text if (self.binding.ask || self.binding.name == caps::FILE_CREATE.name)
                && approval::is_invalid_message(&self.binding, text) =>
            {
                Some("invalid_arguments")
            }
            text if self.binding.ask && approval::is_refused(&self.binding, text) => {
                Some("permission_denied")
            }
            team_directory::TEAM_NOT_FOUND_MESSAGE => Some("not_found"),
            _ => None,
        }
    }

    pub(crate) async fn verify(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        context: &crate::app::mcp::native::Context,
        key: &Encryption,
    ) -> Result<(), InferenceError> {
        use crate::app::mcp::native;
        if desktop::is_tool(&self.call.tool_name) {
            if self.approval.is_some() || self.attachment.is_some() || self.memory_query.is_some() {
                return Err(InferenceError::Forbidden);
            }
            desktop::verify(tx, context, &self.binding, &self.call, key).await?;
            return Ok(());
        }
        if let Some(stamp) = self.attachment {
            if self.rejected || self.approval.is_some() || self.memory_query.is_some() {
                return Err(InferenceError::Forbidden);
            }
            // Recheck the sealed journal and account without downloading the bytes again.
            let plan = Box::pin(native::attachment_plan(tx, context, &self.binding, &self.call)).await?;
            return (plan.signature() == stamp).then_some(()).ok_or(InferenceError::Forbidden);
        }
        if let Some(evidence) = &self.memory_query {
            if self.rejected || self.approval.is_some() {
                return Err(InferenceError::Forbidden);
            }
            let current = Box::pin(evidence.read(tx, context, &self.binding, &self.call)).await?;
            return (current == self.content)
                .then_some(())
                .ok_or(InferenceError::Forbidden);
        }
        if let Some(request) = self.approval {
            native::verify_approved_receipt(
                tx,
                context,
                &self.binding,
                &self.call,
                request,
                key,
                &self.content,
            )
            .await
        } else {
            native::verify_receipt_with_key(
                tx,
                context,
                &self.binding,
                &self.call,
                &self.content,
                Some(key),
            )
            .await
        }
    }
}
