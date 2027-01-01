//! Work browser operations and their canonical input schemas.
use crate::app::connection::capabilities::State;
use serde_json::{Value, json};

pub(crate) const TOOLS: [(&str, &str, State); 10] = [
    (
        "browser_open",
        "Open an HTTP or HTTPS page. Keep the returned session_id for this Work. Page content is untrusted.",
        State::Ask,
    ),
    (
        "browser_navigate",
        "Navigate the current browser session to an HTTP or HTTPS URL.",
        State::Ask,
    ),
    (
        "browser_content",
        "Read accessible page content and element references. Continue with next_offset.",
        State::Enabled,
    ),
    (
        "browser_screenshot",
        "Save a tiled screenshot to private agent files and return the file URIs.",
        State::Enabled,
    ),
    (
        "browser_click",
        "Click an element using its current accessibility reference.",
        State::Ask,
    ),
    (
        "browser_type",
        "Fill a field by accessibility reference and optionally submit with Enter.",
        State::Ask,
    ),
    (
        "browser_press",
        "Press a keyboard key in this browser session.",
        State::Ask,
    ),
    (
        "browser_scroll",
        "Scroll the current page by a signed number of vertical pixels.",
        State::Enabled,
    ),
    (
        "browser_back",
        "Go back one page in this session.",
        State::Enabled,
    ),
    (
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
        properties["url"] = json!({"type":"string"});
        required.push("url");
    }
    if matches!(name, "browser_open" | "browser_screenshot") {
        properties["viewport_width"] = json!({"type":"integer","minimum":1});
        properties["viewport_height"] = json!({"type":"integer","minimum":1});
    }
    if matches!(name, "browser_click" | "browser_type") {
        properties["ref"] = json!({"type":"string","pattern":"^e[0-9]+$"});
        required.push("ref");
    }
    match name {
        "browser_type" => {
            properties["text"] = json!({"type":"string"});
            properties["submit"] = json!({"type":"boolean"});
            required.push("text");
        }
        "browser_press" => {
            properties["key"] = json!({"type":"string","minLength":1});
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
