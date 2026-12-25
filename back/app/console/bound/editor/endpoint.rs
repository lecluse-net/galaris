//! One private transport per authorized gateway request. No listener or
//! detached forwarding task survives a cancellation or a revoked session.

use std::{
    io::{self, Read, Write},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};

use sqlx::PgConnection;
use ssh2::{BlockDirections, Channel, Session};
use tokio::{
    io::{AsyncRead, AsyncWrite, Interest, ReadBuf, unix::AsyncFd},
    net::TcpStream,
    sync::{Semaphore, SemaphorePermit},
};
use uuid::Uuid;

use super::{BoundConsole, EMBEDDED, EXTERNAL, REJECTED, ReadError, UNAVAILABLE, native, sftp};
use crate::core::http::AppState;

// Long-lived gateway channels have a separate budget. Keep the existing SSH
// handshake budget available for diagnostics and other Console consumers.
static SSH_STREAMS: Semaphore = Semaphore::const_new(128);
// A single editor bootstrap may request dozens of assets simultaneously.
// Queue its handshakes rather than taking all eight shared Console slots.
static SSH_HANDSHAKES: Semaphore = Semaphore::const_new(4);
const BROKER: &str = "code-executor:8766";

pub(crate) struct EditorEndpoint {
    pub(crate) host: String,
    pub(crate) credential: Option<String>,
    pub(super) key: Option<native::Installation>,
    pub(super) port: Option<u16>,
    ssh: Option<sftp::ConsoleCredentials>,
    id: Uuid,
}

impl BoundConsole {
    pub(crate) async fn editor_endpoint(
        &self,
        db: &mut PgConnection,
        state: &AppState,
        id: Uuid,
    ) -> Result<EditorEndpoint, &'static str> {
        if self.embedded() {
            let token = tokio::fs::read_to_string("/run/galaris-code/token")
                .await.map_err(|_| REJECTED)?;
            let token = token.trim();
            if token.len() < 32 || !token.bytes().all(|c| c.is_ascii_graphic()) {
                return Err(REJECTED);
            }
            return Ok(EditorEndpoint {
                host: BROKER.into(),
                credential: Some(token.to_owned()),
                key: None,
                port: None,
                ssh: None,
                id,
            });
        }
        let key = native::active_in(db, self.connection, &self.credentials, state.encryption.as_deref())
            .await.map_err(|_| UNAVAILABLE)?;
        let (port, credential) = if key.is_some() {
            // A signed helper is the sole authority for this installation.
            // Never forward a stale legacy bearer into its private channel.
            (None, None)
        } else {
            let (port, token) = self.legacy_editor.as_ref().ok_or("code_runtime_not_configured")?;
            if token.is_empty() || !token.bytes().all(|c| c.is_ascii_graphic()) {
                return Err(REJECTED);
            }
            (Some(*port), Some(token.clone()))
        };
        Ok(EditorEndpoint {
            host: "localhost".into(),
            credential,
            key,
            port,
            ssh: Some(self.credentials.clone()),
            id,
        })
    }
}

pub(crate) trait EditorIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> EditorIo for T {}
pub(crate) type EditorStream = Box<dyn EditorIo>;

impl EditorEndpoint {
    pub(crate) async fn connect(self) -> Result<EditorStream, &'static str> {
        let Some(ssh) = self.ssh else {
            let socket = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(BROKER))
                .await.map_err(|_| EMBEDDED)?.map_err(|_| EMBEDDED)?;
            return Ok(Box::new(socket));
        };
        let permit = SSH_STREAMS.try_acquire().map_err(|_| "code_editor_busy")?;
        let _handshake = tokio::time::timeout(
            Duration::from_secs(5), SSH_HANDSHAKES.acquire(),
        ).await.map_err(|_| "code_editor_busy")?.map_err(|_| EXTERNAL)?;
        let (session, channel) = sftp::with_session_for(
            ssh,
            Duration::from_secs(15),
            move |session, deadline| {
                let channel = if let Some(key) = self.key {
                    let files = session.sftp().map_err(|e| sftp::transport_error(&e))?;
                    let home = sftp::home(session, &files, deadline)?;
                    let mut stream = key.authenticated_channel(
                        session, &files, &home, deadline, &key.executable(&home),
                        &["editor", "proxy", &self.id.to_string()], b"",
                    )?;
                    let mut ack = [0; 3];
                    stream.read_exact(&mut ack).map_err(|_| ReadError::Transport)?;
                    if &ack != b"OK\n" {
                        return Err(ReadError::Authentication);
                    }
                    stream
                } else {
                    let port = self.port.ok_or(ReadError::InvalidConfiguration)?;
                    session.channel_direct_tcpip("127.0.0.1", port, None)
                        .map_err(|e| sftp::transport_error(&e))?
                };
                Ok((session.clone(), channel))
            },
        ).await.map_err(|_| EXTERNAL)?;
        let stream = SshStream::new(session, channel, permit).map_err(|_| EXTERNAL)?;
        Ok(Box::new(stream))
    }
}

type Wait = Option<Pin<Box<dyn Future<Output = io::Result<()>> + Send>>>;

struct SshStream {
    session: Arc<AsyncFd<Session>>,
    channel: Channel,
    read_wait: Wait,
    write_wait: Wait,
    pending: Vec<u8>,
    sent: usize,
    _permit: SemaphorePermit<'static>,
}

impl SshStream {
    fn new(session: Session, channel: Channel, permit: SemaphorePermit<'static>) -> io::Result<Self> {
        session.set_blocking(false);
        Ok(Self {
            // SAFETY: with_session owns the connected TCP stream through Session.
            // Neither this wrapper nor its channel replaces the socket, and the
            // registration keeps the session alive until the last waiter drops.
            session: Arc::new(unsafe { AsyncFd::register(session) }?),
            channel,
            read_wait: None,
            write_wait: None,
            pending: Vec::new(),
            sent: 0,
            _permit: permit,
        })
    }

    fn flush_pending(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.sent < self.pending.len() {
            let n = ready!(poll_channel(
                &self.session, &mut self.write_wait, cx,
                || self.channel.write(&self.pending[self.sent..]),
            ))?;
            if n == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.sent += n;
        }
        self.pending.clear();
        self.sent = 0;
        Poll::Ready(Ok(()))
    }
}

// libssh2 may buffer decrypted data, and either operation can wait on
// either network direction (e.g. a write waiting for a window update).
fn poll_channel<T>(
    socket: &Arc<AsyncFd<Session>>,
    wait: &mut Wait,
    cx: &mut Context<'_>,
    mut operation: impl FnMut() -> io::Result<T>,
) -> Poll<io::Result<T>> {
    loop {
        match operation() {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
            result => {
                *wait = None;
                return Poll::Ready(result);
            }
        }
        let pending = wait.get_or_insert_with(|| {
            let interest = match socket.get_ref().block_directions() {
                BlockDirections::Outbound => Interest::WRITABLE,
                BlockDirections::Both => Interest::READABLE | Interest::WRITABLE,
                _ => Interest::READABLE,
            };
            let socket = Arc::clone(socket);
            Box::pin(async move {
                socket.ready(interest).await?.clear_ready();
                Ok(())
            })
        });
        ready!(pending.as_mut().poll(cx))?;
        *wait = None;
    }
}

impl AsyncRead for SshStream {
    fn poll_read(
        self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if buf.remaining() != 0 {
            let n = ready!(poll_channel(&this.session, &mut this.read_wait, cx, || {
                this.channel.read(buf.initialize_unfilled())
            }))?;
            buf.advance(n);
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for SshStream {
    fn poll_write(
        mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8],
    ) -> Poll<io::Result<usize>> {
        ready!(self.flush_pending(cx))?;
        // Keep a stable buffer across EAGAIN as required by libssh2.
        let n = data.len().min(32 * 1024);
        self.pending.extend_from_slice(&data[..n]);
        if let Poll::Ready(Err(error)) = self.flush_pending(cx) {
            return Poll::Ready(Err(error));
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.flush_pending(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.flush_pending(cx))?;
        let this = self.get_mut();
        poll_channel(&this.session, &mut this.write_wait, cx, || {
            this.channel.send_eof().map_err(io::Error::from)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn malformed_external_credentials_never_fall_back_to_the_embedded_broker() {
        let endpoint = EditorEndpoint {
            host: "localhost".into(),
            credential: Some("example".into()),
            key: None,
            port: Some(8766),
            ssh: Some(sftp::ConsoleCredentials {
                host: String::new(),
                port: 22,
                username: "fixture".into(),
                private_key: "invalid".into(),
                passphrase: None,
                known_host_key: String::new(),
            }),
            id: Uuid::new_v4(),
        };
        assert!(matches!(endpoint.connect().await, Err(EXTERNAL)));
    }

    #[tokio::test]
    #[ignore = "requires the isolated OpenSSH fixture"]
    async fn official_ssh_gateway_keeps_binary_frames_intact_under_backpressure() {
        let fixture = std::path::PathBuf::from(std::env::var("GALARIS_TEST_SFTP_FIXTURE").unwrap());
        let read = |file: &str| std::fs::read_to_string(fixture.join(file)).unwrap();
        let credentials = sftp::ConsoleCredentials {
            host: "127.0.0.1".into(),
            port: read("port").trim().parse().unwrap(),
            username: "fixture-code".into(),
            private_key: read("client"),
            passphrase: Some("synthetic-secret".into()),
            known_host_key: read("server.pub"),
        };
        let (session, channel) = sftp::with_session(
            credentials,
            |session, _| {
                let mut channel = session.channel_session().map_err(|e| sftp::transport_error(&e))?;
                channel.exec("cat").map_err(|e| sftp::transport_error(&e))?;
                Ok((session.clone(), channel))
            },
        ).await.unwrap();
        let permit = SSH_STREAMS.try_acquire().unwrap();
        let stream = SshStream::new(session, channel, permit).unwrap();
        let (mut reader, mut writer) = tokio::io::split(stream);
        let sent = (0..3_000_123).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let mut received = vec![];
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::try_join!(
                async {
                    writer.write_all(&sent).await?;
                    writer.shutdown().await
                },
                async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    reader.read_to_end(&mut received).await
                },
            )
        }).await.unwrap().unwrap();
        assert_eq!(sent.len(), received.len());
        assert!(sent == received);
    }
}
