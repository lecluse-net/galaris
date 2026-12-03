//! Bounded JSON frames shared by the backend modules.

use std::io::{BufRead, Read, Write};

use serde_json::Value;

pub mod ai_execution;
pub mod failure_journal;
pub mod http_transport;
pub mod sse;

pub const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;

pub fn receive(input: &mut impl BufRead) -> Result<Value, &'static str> {
    let mut line = Vec::new();
    input
        .take(MAX_FRAME_BYTES)
        .read_until(b'\n', &mut line)
        .map_err(|_| "could not read turn frame")?;
    if !line.ends_with(b"\n") {
        return Err("missing or oversized turn frame");
    }
    serde_json::from_slice(&line).map_err(|_| "invalid turn frame")
}

pub fn send(output: &mut impl Write, frame: Value) -> Result<(), &'static str> {
    serde_json::to_writer(&mut *output, &frame).map_err(|_| "could not encode turn frame")?;
    writeln!(output)
        .and_then(|()| output.flush())
        .map_err(|_| "could not send turn frame")
}
