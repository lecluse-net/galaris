use std::sync::Arc;

use rig_core::{
    completion::CompletionRequest,
    message::{AssistantContent, Message},
};

pub(super) fn strip_provider_items(request: &mut CompletionRequest) {
    // The bridge has no resumable reasoning IDs. Keep canonical assistant
    // text and tool call IDs, which still address a local replay or correction.
    request.chat_history.retain_mut(|message| {
        let Message::Assistant(assistant) = Arc::make_mut(message) else {
            return true;
        };
        assistant.origin = None;
        assistant.content = std::mem::take(&mut assistant.content)
            .into_iter()
            .filter(|item| {
                !matches!(
                    item,
                    AssistantContent::Reasoning(_) | AssistantContent::Opaque(_)
                )
            })
            .map(AssistantContent::into_canonical)
            .collect();
        !assistant.content.is_empty()
    });
}
