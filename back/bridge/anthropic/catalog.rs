use crate::app::llm::provider_specialized::*;

pub(crate) struct Resources;

#[async_trait::async_trait]
impl Catalog for Resources {
    fn authenticate(
        &self,
        request: reqwest::RequestBuilder,
        key: Option<&str>,
    ) -> reqwest::RequestBuilder {
        match key {
            Some(key) => request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01"),
            None => request,
        }
    }
}
