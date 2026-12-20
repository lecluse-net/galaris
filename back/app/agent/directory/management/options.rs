//! Project only fields needed to choose a manager, model, voice or harness.
//! Neither endpoint credentials nor provider parameters enter agent context.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    category: String,
    #[serde(default)]
    skip: i64,
    #[serde(default = "default_limit")]
    limit: i64,
}

impl Permit {
    pub(super) async fn options(
        &self,
        tx: &mut Tx<'_>,
        args: Map<String, Value>,
    ) -> Result<Value, InferenceError> {
        let Selection {
            category,
            skip,
            limit,
        } = serde_json::from_value(Value::Object(args)).map_err(|_| INVALID)?;
        if skip < 0 || !(1..=500).contains(&limit) {
            return Err(INVALID);
        }
        let global = self.global_manager && self.global_delegation;
        if category == "managers" {
            let labels = crate::core::user::lock_manager_labels(tx, self.manager, global, skip, limit)
                .await
                .map_err(|_| InferenceError::Storage)?;
            let items: Vec<_> = labels.into_iter()
                .map(|(id, label)| json!({"id":id,"agent_id":null,"label":label}))
                .collect();
            let mut page = json!({"agent_id":null,"items":items,"skip":skip,"limit":limit});
            // Only the single-manager variant carries a total in the API.
            if !global {
                page["total"] = json!(1);
            }
            return Ok(page);
        }
        use crate::app::{harnesses::external, llm::profile_selection};
        let (items, total) = match category.as_str() {
            "profiles" => profile_selection::profile_options(tx, skip, limit).await,
            "harnesses" => external::options(tx, skip, limit).await,
            "voices" => profile_selection::speech_options(tx, skip, limit).await,
            _ => return Err(INVALID),
        }.map_err(|_| InferenceError::Storage)?;
        Ok(json!({"agent_id":null,"items":items,"total":total,"skip":skip,"limit":limit}))
    }
}

impl Permit {
    /// Append live provider voices after stored TTS models and paginate the
    /// combined catalogue, even if a page crosses the boundary.
    pub(crate) fn append_voices(
        &self,
        page: &mut Value,
        voices: Vec<(i32, String, String)>,
    ) -> Result<(), InferenceError> {
        if self.query != AgentReference::Options {
            return Err(InferenceError::Forbidden);
        }
        let total = page["total"].as_u64().ok_or(INVALID)?;
        let offset = page["skip"].as_u64().ok_or(INVALID)?.saturating_sub(total);
        let limit = page["limit"].as_u64().ok_or(INVALID)?;
        page["total"] = json!(total + voices.len() as u64);
        let items = page["items"].as_array_mut().ok_or(INVALID)?;
        let remaining = (limit as usize).saturating_sub(items.len());
        for (model, code, label) in voices.into_iter().skip(offset as usize).take(remaining) {
            let choice = crate::app::agent::creation::preferences::realtime_selection(model, &code);
            items.push(json!({"agent_id":null,"label":label,"value":choice}));
        }
        Ok(())
    }
}
