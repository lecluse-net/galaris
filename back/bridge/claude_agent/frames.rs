use galaris_app_inference::error::WireError;
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

pub async fn send_frame(
    output: &mut (impl AsyncWrite + Unpin),
    frame: &Value,
) -> Result<(), WireError> {
    let mut bytes = serde_json::to_vec(frame)
        .map_err(|_| WireError::Protocol("Claude Agent input could not be encoded."))?;
    bytes.push(b'\n');
    let blocked = |_| WireError::Protocol("Claude Agent input closed before admission.");
    output.write_all(&bytes).await.map_err(blocked)?;
    output.flush().await.map_err(blocked)
}

pub struct FrameReader<R> {
    reader: R,
    pending: Vec<u8>,
}

impl<R: AsyncBufRead + Unpin> FrameReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            pending: Vec::new(),
        }
    }

    pub async fn read(&mut self) -> Result<Option<Value>, WireError> {
        loop {
            let available = self.reader.fill_buf().await.map_err(|_| {
                WireError::Protocol("Claude Agent output closed while reading a frame.")
            })?;
            if available.is_empty() {
                return parse_frame(&std::mem::take(&mut self.pending));
            }
            let newline = available.iter().position(|&byte| byte == b'\n');
            let count = newline.map_or(available.len(), |index| index + 1);
            self.pending.try_reserve(count).map_err(|_| {
                WireError::Unavailable("Insufficient memory for the Claude Agent frame.")
            })?;
            self.pending.extend_from_slice(&available[..count]);
            self.reader.consume(count);
            if newline.is_some()
                && let Some(frame) = parse_frame(&std::mem::take(&mut self.pending))?
            {
                return Ok(Some(frame));
            }
        }
    }

    pub async fn drain(&mut self) {
        let _ = tokio::io::copy(&mut self.reader, &mut tokio::io::sink()).await;
    }
}

fn parse_frame(bytes: &[u8]) -> Result<Option<Value>, WireError> {
    // The pinned CLI can print startup diagnostics outside the JSON protocol.
    // Never log an unparsed frame.
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Ok(None);
    }
    serde_json::from_slice(bytes)
        .map(Some)
        .map_err(|_| WireError::Protocol("Claude Agent returned invalid stream JSON."))
}
