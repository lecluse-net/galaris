//! Deterministic composer directive names, independent of tool authorization.

use serde::Serialize;

#[derive(Serialize)]
pub struct Catalogue {
    commands: Vec<&'static str>,
}

/// Keep the same Task-driver vocabulary as the conversation controller.
/// A name is not an approval to execute a command in a specific runtime.
pub fn for_driver(driver: &str, direct: bool) -> Catalogue {
    let mut commands = vec!["task"];
    if driver.trim().eq_ignore_ascii_case("internal") {
        commands.extend(["exec", "plan"]);
    }
    commands.extend(["standard", "high", "effort", "approve"]);
    if direct {
        commands.push("deep");
    }
    Catalogue { commands }
}
