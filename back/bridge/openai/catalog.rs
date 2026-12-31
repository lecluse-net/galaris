use crate::app::llm::provider_resources::resource;
use crate::app::llm::provider_specialized::*;
use serde_json::Value;

pub(crate) struct Resources;

#[async_trait::async_trait]
impl Catalog for Resources {
    fn supplement(&self, models: &mut Vec<Value>, capability: &str) {
        if capability != "speech" {
            return;
        }
        for voice in [
            "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse", "marin", "cedar",
        ] {
            let mut label = voice.to_owned();
            label[..1].make_ascii_uppercase();
            models.push(resource(
                &format!("voice:{voice}"),
                &label,
                "voice",
                "provider-catalog",
            ));
        }
    }
}
