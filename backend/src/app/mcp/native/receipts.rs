//! Sealed results rechecked against their live scope before reuse.
use super::*;
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ToolReceipt {
    pub call: EffectCall,
    pub binding: Binding,
    pub content: Value,
    pub rejected: bool,
    pub approval: Option<Uuid>,
}

impl ToolReceipt {
    pub(crate) async fn verify(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        context: &crate::app::mcp::native::Context,
        key: &Encryption,
    ) -> Result<(), InferenceError> {
        use crate::app::mcp::native;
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
