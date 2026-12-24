//! A signed file declaration restricts a read-only HTTP account to named resources.
//! Only the live connection supplies the destination and bearer credential.
use crate::{
    app::connection::runtime::ProtocolValues, bridge::file_locator::Entry,
    core::params::crypto::Encryption,
};
use reqwest::{Client, Method, Response, StatusCode, Url};
use std::time::Duration;

pub(super) struct Files {
    names: Vec<String>,
    root: Url,
    token: String,
    client: Client,
}

impl Files {
    pub(super) fn new(
        account: ProtocolValues,
        names: Vec<String>,
        encryption: Option<&Encryption>,
    ) -> Option<Self> {
        let key = account.config["param_map"]["token"].as_str()?;
        if !account.values.is_secret(key) {
            return None;
        }
        let token = account.values.effective_value(key, encryption).ok()??;
        let root = Url::parse(account.config["base_url"].as_str()?).ok()?;
        let local = root.scheme() == "http"
            && root.host_str() == Some("127.0.0.1")
            && std::env::var("APP_ENV").as_deref() == Ok("dev");
        if token.is_empty()
            || (!local && root.scheme() != "https")
            || root.host_str().is_none()
            || !root.username().is_empty()
            || root.password().is_some()
            || root.query().is_some()
            || root.fragment().is_some()
        {
            return None;
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .ok()?;
        Some(Self {
            names,
            root,
            token,
            client,
        })
    }

    async fn request(&self, name: &str, method: Method) -> Option<Response> {
        if !self.names.iter().any(|allowed| allowed == name) {
            return None;
        }
        let mut url = self.root.clone();
        url.path_segments_mut().ok()?.pop_if_empty().push(name);
        let response = self
            .client
            .request(method, url)
            .bearer_auth(&self.token)
            .send()
            .await
            .ok()?;
        (response.status() == StatusCode::OK).then_some(response)
    }

    pub(super) async fn open(&self, name: &str) -> Option<Response> {
        self.request(name, Method::GET).await
    }

    async fn info(&self, name: &str) -> Result<Entry, StatusCode> {
        let response = self
            .request(name, Method::HEAD)
            .await
            .ok_or(StatusCode::NOT_FOUND)?;
        let size = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .ok_or(StatusCode::BAD_GATEWAY)?;
        Ok(Entry {
            capabilities: crate::bridge::file_locator::NAMED_FILES,
            path: name.to_owned(),
            directory: false,
            size,
            modified: None,
            mime: mime_guess::from_path(name)
                .first_or_octet_stream()
                .to_string(),
            etag: response
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
        })
    }

    pub(super) async fn browse(&self, name: &str, list: bool) -> Result<Vec<Entry>, StatusCode> {
        if !name.is_empty() {
            if list {
                return Err(StatusCode::NOT_FOUND);
            }
            return Ok(vec![self.info(name).await?]);
        }
        if !list {
            return Ok(vec![Entry {
                capabilities: crate::bridge::file_locator::NAMED_FILES,
                path: String::new(),
                directory: true,
                size: 0,
                modified: None,
                mime: "inode/directory".into(),
                etag: None,
            }]);
        }
        futures_util::future::try_join_all(self.names.iter().map(|name| self.info(name))).await
    }
}
