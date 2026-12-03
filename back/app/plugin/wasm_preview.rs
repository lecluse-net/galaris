//! Version 2 of the preview converter ABI.

use std::io::{BufRead, Write};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

use crate::wasm_guest::{Guest, MAX_MODULE_BYTES, MAX_TRANSFER_BYTES, Transform};

struct Preview {
    guest: Guest,
    convert: Transform,
}

impl Preview {
    fn load(bytes: &[u8]) -> Result<Self, &'static str> {
        let guest = Guest::load(bytes)?;
        let convert = guest.function("galaris_preview")?;
        Ok(Self { guest, convert })
    }

    fn convert(&mut self, input: &[u8], max_output: usize) -> Result<String, &'static str> {
        if !(1..=MAX_TRANSFER_BYTES).contains(&max_output) {
            return Err("WebAssembly preview transfer exceeds its limits");
        }
        let buffer = self.guest.input(input, max_output)?;
        self.guest.text(&self.convert, &buffer, max_output)
    }
}

pub(super) fn qualify_module(module: &[u8]) -> Result<(), &'static str> {
    Preview::load(module)?;
    Ok(())
}

pub(super) fn convert(
    module: &[u8],
    source: &[u8],
    maximum: usize,
) -> Result<String, &'static str> {
    Preview::load(module)?.convert(source, maximum)
}

#[derive(Deserialize)]
struct Request {
    module: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Action {
    Validate,
    Convert {
        source: String,
        max_output_bytes: usize,
    },
}

fn decode(value: String, limit: usize) -> Result<Vec<u8>, &'static str> {
    if value.len() > limit.div_ceil(3) * 4 {
        return Err("WebAssembly preview payload exceeds its limit");
    }
    let bytes = STANDARD
        .decode(value)
        .map_err(|_| "invalid WebAssembly preview payload")?;
    if bytes.len() > limit {
        return Err("WebAssembly preview payload exceeds its limit");
    }
    Ok(bytes)
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid WebAssembly preview request")?;
    let module = decode(request.module, MAX_MODULE_BYTES)?;
    let mut preview = Preview::load(&module)?;
    match request.action {
        Action::Validate => send(output, json!({"kind":"validated"})),
        Action::Convert {
            source,
            max_output_bytes,
        } => {
            let source = decode(source, MAX_TRANSFER_BYTES)?;
            let content = preview.convert(&source, max_output_bytes)?;
            send(
                output,
                json!({"kind":"preview","content":STANDARD.encode(content)}),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(body: &str) -> Vec<u8> {
        wat::parse_str(format!(
            "(module (memory (export \"memory\") 1)
              (func (export \"galaris_allocate\") (param i32) (result i32) i32.const 16)
              (func (export \"galaris_preview\") (param i32 i32 i32) (result i32) {body}))"
        ))
        .unwrap()
    }

    #[test]
    fn enforces_preview_buffer_and_output_limits() {
        let mut preview = Preview::load(&module("local.get 1")).unwrap();
        assert_eq!(preview.convert(b"hello", 5).unwrap(), "hello");
        assert!(preview.convert(b"hello", 4).is_err());
        assert!(preview.convert(&[255], 4).is_err());
        assert!(preview.convert(&vec![0; 65536], 65536).is_err());
    }

    #[test]
    fn rejects_host_imports_and_exhausts_runaway_guest_fuel() {
        let import = wat::parse_str("(module (import \"host\" \"read\" (func)))").unwrap();
        assert!(Preview::load(&import).is_err());
        let mut preview = Preview::load(&module("(loop br 0) unreachable")).unwrap();
        assert_eq!(
            preview.convert(b"input", 20),
            Err("WebAssembly transform trapped or exhausted its execution budget")
        );
    }
}
