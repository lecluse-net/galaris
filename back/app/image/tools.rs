use serde_json::{Value, json};

pub(crate) fn generate_schema() -> Value {
    json!({"additionalProperties":false,"properties":{"prompt":{"type":"string"},"attachments":{"anyOf":[{"type":"string"},{"items":{"type":"string"},"type":"array"},{"type":"null"}],"default":null},"destination":{"default":"","title":"Destination"},"width":{"anyOf":[{"description":"Preferred output dimension in pixels; native size is chosen best effort. Supply both width and height.","minimum":1,"type":"integer"},{"type":"null"}],"default":null},"height":{"anyOf":[{"description":"Preferred output dimension in pixels; native size is chosen best effort. Supply both width and height.","minimum":1,"type":"integer"},{"type":"null"}],"default":null}},"required":["prompt"],"type":"object"})
}

pub(crate) fn generate_preview(fields: &Value) -> String {
    format!("image_generate · {}",fields)
}

pub(crate) fn from_pdf_schema() -> Value {
    json!({"additionalProperties":false,"properties":{"file":{"type":"string"},"destination":{"type":"string"},"page":{"default":1,"description":"Physical PDF page number, starting at 1.","minimum":1,"type":"integer"}},"required":["file","destination"],"type":"object"})
}

pub(crate) fn from_pdf_preview(fields: &Value) -> String {
    format!("image_from_pdf · {} · page {} → {}",fields["file"],fields["page"],fields["destination"])
}

pub(crate) const IMAGE_GENERATE: &str = "image_generate";
pub(crate) const IMAGE_GENERATE_DESCRIPTION: &str = "Generate or edit a private image with your configured model. Use destination file:// and optional readable image attachments. For 4K UHD pass width=3840 and height=2160. Swap them for portrait or set both to 4096 for a square. Native sizes depend on the model. Report the returned URI and actual dimensions. Never present an upscaled image as native 4K.";

pub(crate) const IMAGE_FROM_PDF: &str = "image_from_pdf";
pub(crate) const IMAGE_FROM_PDF_DESCRIPTION: &str = "Render one physical page of a readable PDF to a private PNG. Use destination file:// and a 1-based page. Rendered at 144 dpi when memory permits. Never overwrites the original.";

pub(crate) const IMAGE_READ: &str = "image_read";
pub(crate) const IMAGE_READ_DESCRIPTION: &str = "Pass the exact image URI as file to see an attachment or other readable image. No file_read or base64 is needed. Optionally provide a prompt. The private Memory result may be reused for identical bytes, prompt and language.";
