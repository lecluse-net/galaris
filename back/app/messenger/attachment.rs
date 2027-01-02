#[derive(Debug, PartialEq, serde::Serialize)]
pub struct ReceivedFile {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub url: Option<String>,
    pub size: Option<i64>,
    pub kind: &'static str,
}
