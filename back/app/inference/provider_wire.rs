//! Wire operations used by admitted physical calls. The server selects the adapters.
pub(crate) mod messages {
    crate::execution_ports::execution_port! {
        types {
            type Messages;
        }
        constants {}
        sync {
            fn with_sdk_betas(
                request: reqwest::RequestBuilder,
                headers: &axum::http::HeaderMap,
            ) -> Result<reqwest::RequestBuilder, galaris_app_inference::error::WireError>;
            fn normalize_messages(
                body: &mut serde_json::Map<String, serde_json::Value>,
            ) -> Result<(), galaris_app_inference::error::WireError>;
        }
        async {}
    }
}

crate::execution_ports::execution_port! {
    types {}
    constants {}
    sync {
        fn specialist(code: &str) -> Option<(&'static str, &'static [&'static str])>;
    }
    async {}
}
