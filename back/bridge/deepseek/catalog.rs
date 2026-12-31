use crate::app::llm::provider_resources::number;
use crate::app::llm::provider_specialized::*;
use crate::core::http::ApiError;
use serde_json::{Value, json};

pub(crate) async fn quota(
    base: &str,
    key: Option<&str>,
    _management: Option<&str>,
) -> Result<Value, ApiError> {
    let mut windows = Vec::new();
    let scope = "account";
    let base = base.trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let data = quota_payload(root, "user/balance", key, None).await?;
    for row in array(&data["balance_infos"]) {
        if let Some(currency @ ("USD" | "CNY")) = row["currency"].as_str() {
            windows.extend(amount(
                "balance",
                currency,
                None,
                None,
                number(&row["total_balance"]),
                None,
            ));
        }
    }
    Ok(json!({"windows":windows,"scope":scope,"checked_at":chrono::Utc::now()}))
}
