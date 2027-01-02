use serde::Serialize;

#[derive(Serialize)]
pub struct ConfigurationField {
    pub key: &'static str,
    pub label: &'static str,
    pub required: bool,
    pub placeholder: Option<&'static str>,
}
pub struct InitialModel {
    pub code: &'static str,
    pub name: &'static str,
    pub label: &'static str,
    pub capabilities: &'static [&'static str],
    pub context: Option<i32>,
    pub input: &'static [&'static str],
    pub output: &'static [&'static str],
}
/// User-configured servers that expose model management and a Chat transport.
/// These connections have no fixed catalog URL or mandatory API key.
#[derive(Debug)]
pub struct ManagedProvider {
    pub code: &'static str,
    pub capabilities: &'static [&'static str],
    pub catalog_url: fn(&str) -> String,
    pub catalog_request: fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder,
    pub models: fn(serde_json::Value, &str) -> Option<Vec<serde_json::Value>>,
    pub manage: fn(&reqwest::Client, &str, &str, bool) -> reqwest::RequestBuilder,
    pub management_failure: &'static str,
    pub management_rejection: &'static str,
}

impl PartialEq for ManagedProvider {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code
    }
}

impl Eq for ManagedProvider {}
