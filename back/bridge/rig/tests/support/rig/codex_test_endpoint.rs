//! A loopback-only provider fixture, never part of a production build.

use std::sync::Mutex;

static ROUTE: Mutex<Option<(String, String)>> = Mutex::new(None);

pub(crate) struct Fixture;

impl Fixture {
    pub(crate) fn loopback(model: &str, endpoint: String) -> Self {
        assert!(model.starts_with("synthetic-codex-sse-"));
        let url = url::Url::parse(&endpoint).unwrap();
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert!(url.port().is_some());
        assert_eq!(url.path(), "/backend-api/codex");
        let mut route = ROUTE.lock().unwrap();
        assert!(route.is_none());
        *route = Some((model.to_owned(), endpoint));
        Self
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        ROUTE.lock().unwrap().take();
    }
}

pub(super) fn for_model(model: &str) -> Option<String> {
    ROUTE
        .lock()
        .ok()?
        .as_ref()
        .filter(|(fixture_model, _)| fixture_model == model)
        .map(|(_, endpoint)| endpoint.clone())
}
