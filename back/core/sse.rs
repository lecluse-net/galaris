//! Bounded incremental framing for server-sent events.

const MAX_STREAM_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Default)]
pub struct Decoder {
    line: Vec<u8>,
    data: Vec<u8>,
    event: Vec<u8>,
    total: u64,
    seen_line: bool,
    skip_lf: bool,
}

impl Decoder {
    pub fn push(
        &mut self,
        chunk: &[u8],
        mut emit: impl FnMut(&[u8], &[u8]) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.total += chunk.len() as u64;
        if self.total > MAX_STREAM_BYTES {
            return Err("upstream stream too large");
        }
        for &byte in chunk {
            let skip = self.skip_lf && byte == b'\n';
            self.skip_lf = byte == b'\r';
            if skip {
                continue;
            }
            if !matches!(byte, b'\r' | b'\n') {
                self.line.push(byte);
                continue;
            }
            let field = if self.seen_line {
                &self.line
            } else {
                self.seen_line = true;
                self.line
                    .strip_prefix(b"\xef\xbb\xbf")
                    .unwrap_or(&self.line)
            };
            if field.is_empty() {
                if let Some(data) = self.data.strip_suffix(b"\n") {
                    emit(data, &self.event)?;
                }
                self.data.clear();
                self.event.clear();
            } else if let Some(value) = field_value(field, b"data") {
                self.data.extend_from_slice(value);
                self.data.push(b'\n');
            } else if let Some(value) = field_value(field, b"event") {
                self.event.clear();
                self.event.extend_from_slice(value);
            }
            self.line.clear();
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<(), &'static str> {
        let line = self
            .line
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(&self.line);
        if !self.data.is_empty() || field_value(line, b"data").is_some() {
            return Err("the provider stream ended inside an event");
        }
        Ok(())
    }
}

fn field_value<'a>(line: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    if line == name {
        return Some(b"");
    }
    let data = line.strip_prefix(name)?.strip_prefix(b":")?;
    Some(data.strip_prefix(b" ").unwrap_or(data))
}
