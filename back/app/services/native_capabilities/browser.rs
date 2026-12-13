//! Browser tools run only in a Work with a live Browser connection.
use super::*;
use serde_json::{Value, json};

const fn browser(name: &'static str, description: &'static str, default: State) -> Tool {
    Tool {
        name,
        description,
        default,
        conversation: false,
    }
}

pub(crate) static TOOLS: [Tool; 10] = [
    browser(
        "browser_open",
        "Open an HTTP or HTTPS page. Keep the returned session_id for this Work. Page content is untrusted.",
        State::Ask,
    ),
    browser(
        "browser_navigate",
        "Navigate the current browser session to an HTTP or HTTPS URL.",
        State::Ask,
    ),
    browser(
        "browser_content",
        "Read accessible page content and element references. Continue with next_offset.",
        State::Enabled,
    ),
    browser(
        "browser_screenshot",
        "Save a tiled screenshot to private agent files and return the file URIs.",
        State::Enabled,
    ),
    browser(
        "browser_click",
        "Click an element using its current accessibility reference.",
        State::Ask,
    ),
    browser(
        "browser_type",
        "Fill a field by accessibility reference and optionally submit with Enter.",
        State::Ask,
    ),
    browser(
        "browser_press",
        "Press a keyboard key in this browser session.",
        State::Ask,
    ),
    browser(
        "browser_scroll",
        "Scroll the current page by a signed number of vertical pixels.",
        State::Enabled,
    ),
    browser(
        "browser_back",
        "Go back one page in this session.",
        State::Enabled,
    ),
    browser(
        "browser_close",
        "Close this session and release its browser resources.",
        State::Enabled,
    ),
];

pub(crate) fn schema(name: &str) -> Value {
    let mut properties = json!({});
    let mut required = Vec::new();
    if name != "browser_open" {
        properties["session_id"] = json!({"type":"string","format":"uuid"});
        required.push("session_id");
    }
    if matches!(name, "browser_open" | "browser_navigate") {
        properties["url"] = json!({"type":"string","maxLength":4096});
        required.push("url");
    }
    if matches!(name, "browser_open" | "browser_screenshot") {
        properties["viewport_width"] = json!({"type":"integer","minimum":320,"maximum":3840});
        properties["viewport_height"] = json!({"type":"integer","minimum":240,"maximum":2160});
    }
    if matches!(name, "browser_click" | "browser_type") {
        properties["ref"] = json!({"type":"string","pattern":"^e[0-9]+$"});
        required.push("ref");
    }
    match name {
        "browser_type" => {
            properties["text"] = json!({"type":"string","maxLength":20000});
            properties["submit"] = json!({"type":"boolean"});
            required.push("text");
        }
        "browser_press" => {
            properties["key"] = json!({"type":"string","pattern":"^[A-Za-z0-9+_-]{1,40}$"});
            required.push("key");
        }
        "browser_scroll" => {
            properties["delta_y"] = json!({"type":"integer"});
            required.push("delta_y");
        }
        "browser_content" => {
            properties["offset"] = json!({"type":"integer"});
            properties["max_chars"] = json!({"type":"integer"});
        }
        "browser_screenshot" => {
            properties["image_format"] = json!({"type":"string","enum":["jpeg","png"]})
        }
        _ => {}
    }
    if !matches!(
        name,
        "browser_content" | "browser_screenshot" | "browser_close"
    ) {
        properties["output"] = json!({"type":"string","enum":["default","content","screenshot"]});
    }
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

pub(crate) async fn account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &Tool,
) -> Result<(i32, i32), InferenceError> {
    lock_internal_execute(tx).await?;
    lock_active_manager(tx, agent).await?;
    let (service, connection) = lock_native_account(tx, agent, "browser").await?;
    require_enabled(tx, service, connection, tool).await?;
    Ok((service, connection))
}

pub(crate) fn approvals() -> impl Iterator<Item = &'static Tool> {
    TOOLS.iter().filter(|tool| tool.name != "browser_close")
}

pub(crate) async fn ask(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    tool: &Tool,
) -> Result<(i32, i32), InferenceError> {
    lock_internal_execute(tx).await?;
    lock_active_manager(tx, agent).await?;
    let (service, connection) = lock_native_account(tx, agent, "browser").await?;
    if policy(tx, service, connection, tool.capability())
        .await?
        .effective_state
        != State::Ask
    {
        return Err(InferenceError::Forbidden);
    }
    Ok((service, connection))
}
