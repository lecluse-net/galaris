use crate::bridge::vscode::path as vscode;
use crate::core::http::ApiError;
use serde_json::Value;

pub fn navigation(file: Option<&str>, view: Option<&str>) -> Value {
    vscode::navigation(file, view)
}

pub fn encode_path(path: &str) -> Result<String, ApiError> {
    vscode::encode_path(path)
}
