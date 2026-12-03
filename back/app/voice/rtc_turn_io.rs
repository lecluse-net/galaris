//! Socket IO for the public Sans-I/O TURN client. No private wrapper, TLS
//! fallback, or alternate network path is hidden behind this transport.

use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::BytesMut;
use rtc::{
    crypto,
    ice::candidate::candidate_relay::CandidateRelayConfig,
    peer_connection::transport::{RTCIceCandidate, RTCIceCandidateInit},
    sansio::Protocol,
    shared::{
        TaggedBytesMut, TransportContext, TransportProtocol, turn_framing::TurnStreamDecoder,
    },
    turn::client::{Client, ClientConfig, Event},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, TcpStream, UdpSocket, lookup_host},
    time::{sleep_until, timeout},
};
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{self, RootCertStore, pki_types::ServerName},
};

use crate::rtc_ice::{Fault, TurnTarget, TurnTransport, candidate};

const IO_DEADLINE: Duration = Duration::from_secs(2);
const CLOSE_DEADLINE: Duration = Duration::from_millis(650);

enum Socket {
    Udp(UdpSocket),
    Tcp(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl Socket {
    fn protocol(&self) -> TransportProtocol {
        match self {
            Self::Udp(_) => TransportProtocol::UDP,
            Self::Tcp(_) | Self::Tls(_) => TransportProtocol::TCP,
        }
    }

    fn addresses(&self) -> io::Result<(SocketAddr, SocketAddr)> {
        match self {
            Self::Udp(socket) => Ok((socket.local_addr()?, socket.peer_addr()?)),
            Self::Tcp(socket) => Ok((socket.local_addr()?, socket.peer_addr()?)),
            Self::Tls(socket) => Ok((
                socket.get_ref().0.local_addr()?,
                socket.get_ref().0.peer_addr()?,
            )),
        }
    }

    async fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Udp(socket) => socket.recv(buffer).await,
            Self::Tcp(socket) => socket.read(buffer).await,
            Self::Tls(socket) => socket.read(buffer).await,
        }
    }

    async fn write(&mut self, packet: &[u8]) -> io::Result<()> {
        match self {
            Self::Udp(socket) => {
                if socket.send(packet).await? == packet.len() {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "truncated TURN datagram",
                    ))
                }
            }
            Self::Tcp(socket) => socket.write_all(packet).await,
            Self::Tls(socket) => socket.write_all(packet).await,
        }
    }

    async fn shutdown(&mut self) -> io::Result<()> {
        match self {
            Self::Udp(_) => Ok(()),
            Self::Tcp(socket) => socket.shutdown().await,
            Self::Tls(socket) => socket.shutdown().await,
        }
    }
}

fn tls_connector() -> Result<TlsConnector, Fault> {
    let certificates = rustls_native_certs::load_native_certs();
    let mut store = RootCertStore::empty();
    let (usable, _) = store.add_parsable_certificates(certificates.certs);
    if usable == 0 {
        return Err("TURN TLS trust store has no usable roots".into());
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(store)
    .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn dial(target: &TurnTarget, interfaces: &[IpAddr]) -> Result<Socket, Fault> {
    let host = target
        .host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(&target.host);
    let connector = if target.transport == TurnTransport::Tls {
        Some(tokio::task::spawn_blocking(tls_connector).await??)
    } else {
        None
    };
    let mut failure = None;
    for remote in lookup_host((host, target.port)).await? {
        let Some(ip) = interfaces
            .iter()
            .copied()
            .find(|ip| ip.is_ipv4() == remote.is_ipv4())
        else {
            continue;
        };
        let local = SocketAddr::new(ip, 0);
        if target.transport == TurnTransport::Udp {
            let socket = UdpSocket::bind(local).await?;
            socket.connect(remote).await?;
            return Ok(Socket::Udp(socket));
        }
        let stream = async {
            let socket = if ip.is_ipv4() {
                TcpSocket::new_v4()?
            } else {
                TcpSocket::new_v6()?
            };
            socket.bind(local)?;
            socket.connect(remote).await
        };
        let stream = match timeout(IO_DEADLINE, stream).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                failure = Some(error);
                continue;
            }
            Err(error) => {
                failure = Some(io::Error::new(io::ErrorKind::TimedOut, error));
                continue;
            }
        };
        stream.set_nodelay(true)?;
        return if let Some(connector) = connector {
            let name = ServerName::try_from(host.to_owned())?;
            // A certificate failure terminates this selected transport. No
            // rewrite of the original host and no plaintext retry is allowed.
            let tls = timeout(IO_DEADLINE, connector.connect(name, stream)).await??;
            Ok(Socket::Tls(Box::new(tls)))
        } else {
            Ok(Socket::Tcp(stream))
        };
    }
    Err(failure
        .unwrap_or_else(|| io::Error::other("no TURN address for peer interfaces"))
        .into())
}

pub(super) struct Relay {
    socket: Socket,
    decoder: TurnStreamDecoder,
    pub client: Client,
    local: SocketAddr,
    remote: SocketAddr,
    pub address: Option<SocketAddr>,
}

impl Relay {
    pub async fn open(target: &TurnTarget, bind: &[IpAddr]) -> Result<Self, Fault> {
        let socket = dial(target, bind).await?;
        let (local, remote) = socket.addresses()?;
        let client = Client::new(
            ClientConfig {
                turn_serv_addr: remote.to_string(),
                local_addr: local,
                transport_protocol: socket.protocol(),
                username: target.settings.username.clone(),
                password: target.settings.credential.clone(),
                ..Default::default()
            },
            crypto::default_provider()?,
        )?;
        Ok(Self {
            socket,
            decoder: TurnStreamDecoder::new(),
            client,
            local,
            remote,
            address: None,
        })
    }

    pub async fn write(&mut self) -> Result<(), Fault> {
        while let Some(packet) = self.client.poll_write() {
            if packet.transport.peer_addr != self.remote {
                return Err("unexpected TURN server destination".into());
            }
            timeout(IO_DEADLINE, self.socket.write(&packet.message)).await??;
        }
        Ok(())
    }

    /// Tokio-rustls can accept plaintext into its buffer before TCP accepts
    /// the ciphertext. A final-media receipt needs that last local flush.
    pub async fn flush_terminal_media(&mut self) -> Result<(), Fault> {
        if let Socket::Tls(socket) = &mut self.socket {
            timeout(IO_DEADLINE, socket.flush()).await??;
        }
        Ok(())
    }

    pub async fn read(&mut self, buffer: &mut [u8]) -> Result<(), Fault> {
        let size = self.socket.read(buffer).await?;
        if size == 0 {
            return Err("TURN transport ended".into());
        }
        let now = Instant::now();
        let transport = TransportContext {
            local_addr: self.local,
            peer_addr: self.remote,
            ecn: None,
            transport_protocol: self.socket.protocol(),
        };
        let received = &buffer[..size];
        if self.socket.protocol() == TransportProtocol::UDP {
            self.client.handle_read(TaggedBytesMut {
                now,
                transport,
                message: BytesMut::from(received),
            })?;
        } else {
            self.decoder.extend_from_slice(received);
            while let Some(frame) = self.decoder.next_message()? {
                self.client.handle_read(TaggedBytesMut {
                    now,
                    transport,
                    message: BytesMut::from(&frame[..]),
                })?;
            }
        }
        Ok(())
    }

    pub async fn allocate(
        &mut self,
        target: &TurnTarget,
        buffer: &mut [u8],
    ) -> Result<RTCIceCandidateInit, Fault> {
        let transaction = self.client.allocate(Instant::now())?;
        loop {
            self.write().await?;
            while let Some(event) = self.client.poll_event() {
                match event {
                    Event::AllocateResponse(id, address) if id == transaction => {
                        self.address = Some(address);
                        let relay = CandidateRelayConfig {
                            base_config: candidate(address),
                            rel_addr: self.local.ip().to_string(),
                            rel_port: self.local.port(),
                            ..Default::default()
                        }
                        .new_candidate_relay()?;
                        let mut advertised = RTCIceCandidate::from(&relay).to_json()?;
                        advertised.url = target.settings.urls.first().cloned();
                        return Ok(advertised);
                    }
                    Event::AllocateError(id, error) if id == transaction => {
                        return Err(error.into());
                    }
                    Event::TransactionTimeout(id) if id == transaction => {
                        return Err("TURN allocation timed out".into());
                    }
                    _ => {}
                }
            }
            let deadline = self
                .client
                .poll_timeout()
                .unwrap_or_else(|| Instant::now() + IO_DEADLINE);
            tokio::select! {
                input = self.read(buffer) => input?,
                _ = sleep_until(deadline.into()) => self.client.handle_timeout(Instant::now())?,
            }
        }
    }

    /// Attempt release before dropping the local socket. Failure to deliver a
    /// Refresh response is not a statement about local media or remote expiry.
    pub async fn close(mut self) {
        let _ = timeout(CLOSE_DEADLINE, async {
            if let Some(address) = self.address {
                let _ = async {
                    self.client.relay(address)?.close(Instant::now())?;
                    self.write().await
                }
                .await;
            }
            let _ = self.socket.shutdown().await;
        })
        .await;
    }
}
