use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Deserialize)]
pub struct BotIdentity {
    pub id: i64,
    first_name: String,
    last_name: Option<String>,
    pub username: Option<String>,
    pub is_bot: bool,
    language_code: Option<String>,
    is_premium: Option<bool>,
}

impl BotIdentity {
    pub fn id(&self) -> i64 {
        self.id
    }

    pub fn verified_bot(&self) -> bool {
        self.is_bot && self.id > 0
    }

    pub fn diagnostic(&self) -> (String, String) {
        let detail = match self.username.as_deref().filter(|name| !name.is_empty()) {
            Some(username) => format!("@{username}"),
            None => self.name(),
        };
        (self.id.to_string(), detail)
    }

    pub fn name(&self) -> String {
        match self.last_name.as_deref().filter(|name| !name.is_empty()) {
            Some(last) => format!("{} {last}", self.first_name),
            None => self.first_name.clone(),
        }
    }

    pub fn profile(&self) -> Value {
        let mut profile = json!({"first_name": self.first_name, "is_bot": self.is_bot});
        for (key, value) in [
            (
                "last_name",
                self.last_name.as_ref().map(|value| json!(value)),
            ),
            ("username", self.username.as_ref().map(|value| json!(value))),
            (
                "language_code",
                self.language_code.as_ref().map(|value| json!(value)),
            ),
            ("is_premium", self.is_premium.map(|value| json!(value))),
        ] {
            if let Some(value) = value {
                profile[key] = value;
            }
        }
        profile
    }
}
