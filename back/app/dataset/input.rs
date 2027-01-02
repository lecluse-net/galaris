use serde::{Deserialize, Deserializer};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    pub title: String,
    #[serde(default = "initial_source")]
    pub content: String,
    pub owner_agent_id: Option<i32>,
}

fn initial_source() -> String {
    "[]".into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub content: String,
    pub expected_revision: i32,
    pub expected_lock_version: Option<i32>,
    pub title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub keywords: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    pub summary_content: Option<Option<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub expected_lock_version: i32,
    #[serde(default, deserialize_with = "present")]
    pub title: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub keywords: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    pub summary_content: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub read_only: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    pub global_access: Option<i32>,
    #[serde(default, deserialize_with = "present")]
    pub group_access: Option<i32>,
}

pub fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedRevision {
    pub expected_revision: i32,
}

#[derive(Deserialize)]
pub struct Deletion {
    pub expected_lock_version: i32,
}

#[derive(Deserialize)]
#[serde(default)]
pub struct Page {
    pub page: i64,
    pub page_size: i64,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            page: 1,
            page_size: 50,
        }
    }
}
