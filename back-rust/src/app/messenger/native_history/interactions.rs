use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
pub(super) struct Answer {
    title: String,
    reference: String,
    answer: String,
}

#[derive(Deserialize)]
struct StoredPrompt {
    id: Uuid,
    kind: String,
    reference: String,
    title: String,
    body: String,
    options: Vec<OptionLabel>,
    free_text: bool,
    status: String,
    expires_at: Option<DateTime<Utc>>,
    selected_option: Option<Value>,
}

#[derive(Deserialize, Serialize)]
struct OptionLabel {
    id: String,
    label: String,
}

#[derive(Serialize)]
pub(super) struct Prompt {
    id: Uuid,
    reference: String,
    title: String,
    body: String,
    body_html: Option<()>,
    process_diagram: Option<()>,
    options: Vec<OptionLabel>,
    free_text: bool,
    status: String,
    expires_at: Option<DateTime<Utc>>,
    selected_option_id: Option<String>,
    can_answer: bool,
    is_authorization: bool,
}

pub(super) fn project(value: &str) -> Option<Prompt> {
    let prompt: StoredPrompt = serde_json::from_str(value).ok()?;
    let status = match prompt.status.as_str() {
        "PENDING" if prompt.expires_at.is_some_and(|until| until <= Utc::now()) => "EXPIRED".into(),
        "PENDING" | "PROCESSING" | "RESOLVED" | "EXPIRED" => prompt.status,
        _ => return None,
    };
    Some(Prompt {
        id: prompt.id,
        reference: prompt.reference,
        title: prompt.title,
        body: prompt.body,
        body_html: None,
        process_diagram: None,
        options: prompt.options,
        free_text: prompt.free_text,
        status,
        expires_at: prompt.expires_at,
        selected_option_id: prompt
            .selected_option
            .and_then(|id| id.as_str().map(str::to_owned)),
        can_answer: false,
        is_authorization: matches!(
            prompt.kind.as_str(),
            "remembered_permission" | "tool_action_authorization"
        ),
    })
}
