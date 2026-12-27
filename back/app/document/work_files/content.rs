//! Content of a native Document under its locked live policy, or of one
//! sealed revision. File offsets count bytes, text offsets count characters.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

#[derive(sqlx::FromRow)]
pub(in crate::app::document) struct Revision {
    pub(in crate::app::document) metadata: Value,
    pub(super) content: Option<String>,
    pub(super) file_id: Option<Uuid>,
    pub(super) resource_id: Option<String>,
    pub(in crate::app::document) media_type: String,
}

impl Revision {
    pub(in crate::app::document) async fn bytes(
        &mut self,
        tx: &mut Tx<'_>,
    ) -> Result<Vec<u8>, InferenceError> {
        let bytes = super::super::source::read_content(
            tx,
            Some("native"),
            self.resource_id.as_deref(),
            self.content.take(),
            self.file_id,
        )
        .await
        .map_err(|_| InferenceError::Storage)?;
        if self.metadata["content_hash"] != hex::encode(Sha256::digest(&bytes)) {
            return Err(InferenceError::Forbidden);
        }
        Ok(bytes)
    }

    pub(super) async fn page(
        mut self,
        tx: &mut Tx<'_>,
        input: &Request,
        protected: bool,
    ) -> Result<Value, InferenceError> {
        let limit = input.max_chars.unwrap_or(usize::MAX).max(1);
        let bytes = self.bytes(tx).await?;
        if self.file_id.is_some() {
            if input.selector.is_some() {
                return Err(INVALID);
            }
            return Ok(binary_page(&bytes, &self.media_type, input.offset, limit));
        }
        let source = String::from_utf8(bytes).map_err(|_| INVALID)?;
        if let Some(selector) = &input.selector {
            if self.metadata["document_format"] != "mindmap" {
                return Err(INVALID);
            }
            let (source, media) =
                super::super::mindmap_summary::selections::read(&source, selector)?;
            let mut page = page_with_profile(&source, &media, None, input.offset, limit)?;
            page["selector"] = json!(selector);
            return Ok(page);
        }
        let profile = (self.metadata["document_format"] == "text"
            && self.metadata["content_profile_version"] == 1)
            .then_some(if protected { "rich-text" } else { "document" });
        page_with_profile(&source, &self.media_type, profile, input.offset, limit)
    }
}

fn binary_page(bytes: &[u8], media: &str, offset: usize, limit: usize) -> Value {
    let start = offset.min(bytes.len());
    let end = start.saturating_add(limit).min(bytes.len());
    json!({"encoding":"base64","media_type":media,"content":STANDARD.encode(&bytes[start..end]),
        "start":start,"end":end,"total":bytes.len(),"next_offset":(end < bytes.len()).then_some(end),
        "indexing_status":"excluded","etag":null,"selector":null})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_offsets_count_input_bytes_and_preserve_every_byte() {
        let first = binary_page(b"\0\xffabc", "image/png", 0, 2);
        assert_eq!(first["content"], "AP8=");
        assert_eq!(first["next_offset"], 2);
        let second = binary_page(b"\0\xffabc", "image/png", 2, usize::MAX);
        assert_eq!(second["content"], "YWJj");
        assert!(second["next_offset"].is_null());
    }
}
