//! Keep one smbclient process alive for the selected range. Closing the HTTP
//! body drops the child (kill_on_drop) and releases the shared provider slot.
use super::*;
use axum::body::{Body, Bytes};
use std::io;
use tokio::{
    process::{Child, ChildStdout},
    sync::SemaphorePermit,
};

const CHUNK: u64 = 64 * 1024;
struct Transfer {
    _slot: SemaphorePermit<'static>,
    child: Child,
    output: ChildStdout,
    remaining: u64,
    to_end: bool,
}

impl Transfer {
    async fn next(&mut self) -> io::Result<Option<Bytes>> {
        if self.remaining == 0 {
            return Ok(None);
        }
        let mut bytes = vec![0; self.remaining.min(CHUNK) as usize];
        self.output.read_exact(&mut bytes).await?;
        self.remaining -= bytes.len() as u64;
        if self.remaining == 0 {
            if self.to_end {
                if self.output.read(&mut [0u8]).await? != 0 || !self.child.wait().await?.success() {
                    return Err(io::Error::other("File changed during playback"));
                }
            } else {
                let _ = self.child.kill().await;
            }
        }
        Ok(Some(Bytes::from(bytes)))
    }
}

impl Client {
    pub(crate) async fn playback(
        &self,
        encoded: &str,
        offset: u64,
        length: u64,
        size: u64,
        etag: Option<&str>,
    ) -> Result<Body> {
        timeout(Duration::from_secs(120), async {
            let end = offset
                .checked_add(length)
                .filter(|n| *n <= size)
                .ok_or(StatusCode::RANGE_NOT_SATISFIABLE)?;
            let logical = path(encoded)?;
            let (share, remote) = self.remote(&logical)?;
            let current = self
                .browse(encoded, false)
                .await?
                .pop()
                .ok_or(UNAVAILABLE)?;
            if current.directory || current.size != size || current.etag.as_deref() != etag {
                return Err(CHANGED);
            }
            let slot = SLOTS.acquire().await.map_err(|_| FAILED)?;
            let mut child = self
                .command(&share, &format!("get \"{remote}\" -"))?
                .spawn()
                .map_err(|_| FAILED)?;
            let mut output = child.stdout.take().ok_or(FAILED)?;
            if offset > 0
                && tokio::io::copy(&mut (&mut output).take(offset), &mut tokio::io::sink())
                    .await
                    .map_err(|_| FAILED)?
                    != offset
            {
                return Err(CHANGED);
            }
            let mut transfer = Transfer {
                _slot: slot,
                child,
                output,
                remaining: length,
                to_end: end == size,
            };
            let first = transfer.next().await.map_err(|_| FAILED)?.ok_or(FAILED)?;
            Ok(Body::from_stream(futures_util::stream::try_unfold(
                (transfer, Some(first)),
                |(mut transfer, first)| async move {
                    let next = if first.is_some() {
                        first
                    } else {
                        timeout(Duration::from_secs(30), transfer.next())
                            .await
                            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??
                    };
                    Ok::<_, io::Error>(next.map(|chunk| (chunk, (transfer, None))))
                },
            )))
        })
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
    }
}
