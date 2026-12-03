//! Validate and extract a signed document format without giving its codec host capabilities.

use std::io::{BufRead, Read, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

use crate::wasm_guest::{Guest, MAX_MODULE_BYTES, MAX_TRANSFER_BYTES};

#[derive(Deserialize)]
struct Request {
    module_bytes: usize,
    input_bytes: usize,
    max_input_bytes: usize,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Action {
    Validate,
    Extract { max_text_bytes: usize },
}

fn read_bytes(input: &mut impl Read, length: usize) -> Result<Vec<u8>, &'static str> {
    let mut bytes = vec![0; length];
    input
        .read_exact(&mut bytes)
        .map_err(|_| "incomplete WebAssembly document input")?;
    Ok(bytes)
}

fn inspect(
    module: &[u8],
    source: &[u8],
    max_text: Option<usize>,
) -> Result<Option<String>, &'static str> {
    let mut guest = Guest::load(module)?;
    let validate = guest.function("galaris_validate")?;
    let extract = guest.function("galaris_extract")?;
    let buffer = guest.input(source, max_text.unwrap_or(0))?;
    guest.validate(&validate, &buffer)?;
    max_text
        .map(|size| {
            // The validator may use the buffer as scratch. Extraction receives the original bytes.
            guest.write(&buffer, source)?;
            let text = guest.text(&extract, &buffer, size)?;
            if text.contains('\0') {
                return Err("WebAssembly document text contains a NUL character");
            }
            Ok(text)
        })
        .transpose()
}

pub(super) fn qualify_initial(
    module: &[u8], source: &[u8], max_input: usize, max_text: usize,
) -> Result<(), &'static str> {
    extract_source(module, source, max_input, max_text).map(|_| ())
}

pub(super) fn extract_source(
    module: &[u8], source: &[u8], max_input: usize, max_text: usize,
) -> Result<String, &'static str> {
    check_limits(module.len(), source.len(), max_input, Some(max_text))?;
    inspect(module, source, Some(max_text))?.ok_or("Missing WebAssembly document text")
}

fn check_limits(
    module: usize, source: usize, max_input: usize, max_text: Option<usize>,
) -> Result<(), &'static str> {
    if module > MAX_MODULE_BYTES
        || !(1..=MAX_TRANSFER_BYTES).contains(&max_input)
        || source > max_input
        || max_text.is_some_and(|size| !(1..=MAX_TRANSFER_BYTES).contains(&size))
    {
        return Err("WebAssembly document exceeds its declared byte limits");
    }
    Ok(())
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid WebAssembly document request")?;
    let max_text = match request.action {
        Action::Validate => None,
        Action::Extract { max_text_bytes } => Some(max_text_bytes),
    };
    check_limits(request.module_bytes, request.input_bytes, request.max_input_bytes, max_text)?;
    let module = read_bytes(input, request.module_bytes)?;
    let source = read_bytes(input, request.input_bytes)?;
    let result = inspect(&module, &source, max_text)?;
    send(
        output,
        match result {
            Some(text) => json!({"kind":"extracted", "text":text}),
            None => json!({"kind":"validated"}),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(validator: &str, extractor: &str) -> Vec<u8> {
        wat::parse_str(format!(
            "(module (memory (export \"memory\") 1)
              (func (export \"galaris_allocate\") (param i32) (result i32) i32.const 16)
              (func (export \"galaris_validate\") (param i32 i32) (result i32) {validator})
              (func (export \"galaris_extract\") (param i32 i32 i32) (result i32) {extractor}))"
        ))
        .unwrap()
    }

    #[test]
    fn validation_cannot_change_the_text_extractor_input() {
        let codec = module(
            "local.get 0 i32.const 0 i32.store8 i32.const 0",
            "local.get 1",
        );
        assert_eq!(
            inspect(&codec, "été".as_bytes(), Some(8))
                .unwrap()
                .as_deref(),
            Some("été")
        );
        assert!(inspect(&codec, b"secret\0text", Some(16)).is_err());
        assert!(inspect(&codec, &[255], Some(1)).is_err());
        assert!(inspect(&codec, b"too long", Some(1)).is_err());
    }

    #[test]
    fn invalid_source_or_export_prevents_use() {
        let invalid = module("i32.const 1", "local.get 1");
        let looping = module("i32.const 0", "(loop br 0) unreachable");
        assert!(inspect(&invalid, b"note", None).is_err());
        assert!(inspect(&looping, b"note", Some(4)).is_err());
    }
}
