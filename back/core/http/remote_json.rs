use reqwest::RequestBuilder;
use serde_json::Value;

pub(crate) async fn json_response(request: RequestBuilder) -> Option<Value> {
    // Keep an explicit protocol timeout (WhatsApp or a Matrix long poll).
    let (client, request) = request.build_split();
    let mut request = request.ok()?;
    if request.timeout().is_none() {
        *request.timeout_mut() = crate::core::settings::remote_control_timeout(20);
    }
    response_json(client.execute(request).await.ok()?).await
}

pub(crate) async fn response_json(mut response: reqwest::Response) -> Option<Value> {
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        bytes.try_reserve(chunk.len()).ok()?;
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}
