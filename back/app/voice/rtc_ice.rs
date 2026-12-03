//! Network selection and local UDP candidates owned by a browser peer.

use std::{
    future::poll_fn,
    io,
    net::{IpAddr, SocketAddr},
    task::Poll,
    time::{Duration, Instant},
};

use bytes::BytesMut;
use rtc::{
    crypto,
    ice::{
        candidate::candidate_server_reflexive::CandidateServerReflexiveConfig,
        url::{ProtoType, SchemeType, Url},
    },
    peer_connection::transport::{
        CandidateConfig, CandidateHostConfig, RTCIceCandidate, RTCIceCandidateInit, RTCIceServer,
    },
    sansio::Protocol,
    shared::{TaggedBytesMut, TransportContext, TransportProtocol},
    turn::client::{Client, ClientConfig, Event},
};
use tokio::{
    io::ReadBuf,
    net::{UdpSocket, lookup_host},
    time::{sleep_until, timeout},
};

pub(super) type Fault = Box<dyn std::error::Error + Send + Sync>;
const STUN_DEADLINE: Duration = Duration::from_secs(2);
const MAX_INTERFACES: usize = 8;

/// The caller constructs these from its existing authorized ICE policy. The
/// raw browser list is not changed by server-side selection.
pub struct Server {
    pub url: String,
    pub username: Option<String>,
    pub credential: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TurnTransport {
    Udp,
    Tcp,
    Tls,
}

pub(super) struct TurnTarget {
    pub host: String,
    pub port: u16,
    pub transport: TurnTransport,
    pub settings: RTCIceServer,
}

struct StunTarget {
    host: String,
    port: u16,
    url: String,
}

pub struct IcePlan {
    pub(super) relay: Option<TurnTarget>,
    reflexive: Option<StunTarget>,
}

impl IcePlan {
    /// Keep the historical peer's first supported STUN and first supported
    /// TURN. In particular a failed selected TURNS URI does not fall through
    /// to the next plaintext URL. Browser candidates are gathered separately.
    pub fn from_ordered_servers(servers: Vec<Server>) -> Result<Self, &'static str> {
        let mut plan = Self {
            relay: None,
            reflexive: None,
        };
        for server in servers {
            let parsed = Url::parse_url(&server.url).map_err(|_| "invalid ICE server URI")?;
            if parsed.port == 0 {
                return Err("invalid ICE server port");
            }
            match (parsed.scheme, parsed.proto) {
                (SchemeType::Stun, _) if plan.reflexive.is_none() => {
                    plan.reflexive = Some(StunTarget {
                        host: parsed.host,
                        port: parsed.port,
                        url: server.url,
                    });
                }
                (SchemeType::Turn | SchemeType::Turns, _) if plan.relay.is_none() => {
                    let transport = match (parsed.scheme, parsed.proto) {
                        (SchemeType::Turn, ProtoType::Udp) => TurnTransport::Udp,
                        (SchemeType::Turn, ProtoType::Tcp) => TurnTransport::Tcp,
                        (SchemeType::Turns, ProtoType::Tcp) => TurnTransport::Tls,
                        _ => continue,
                    };
                    let Some(username) = server.username.filter(|value| !value.is_empty()) else {
                        continue;
                    };
                    let Some(credential) = server.credential.filter(|value| !value.is_empty())
                    else {
                        continue;
                    };
                    plan.relay = Some(TurnTarget {
                        host: parsed.host,
                        port: parsed.port,
                        transport,
                        settings: RTCIceServer {
                            urls: vec![server.url],
                            username,
                            credential,
                            ..Default::default()
                        },
                    });
                }
                _ => {}
            }
        }
        Ok(plan)
    }

    pub fn has_relay(&self) -> bool {
        self.relay.is_some()
    }
}

pub(super) struct DirectSocket {
    socket: UdpSocket,
    local: SocketAddr,
    reflexive: Option<SocketAddr>,
}

pub(super) fn check_interfaces(addresses: &[IpAddr]) -> Result<(), &'static str> {
    if addresses.is_empty()
        || addresses.len() > MAX_INTERFACES
        || addresses
            .iter()
            .any(|ip| ip.is_unspecified() || ip.is_multicast())
        || addresses
            .iter()
            .enumerate()
            .any(|(position, ip)| addresses[..position].contains(ip))
    {
        return Err("invalid browser peer interfaces");
    }
    Ok(())
}

pub(super) async fn gather_udp(
    interfaces: &[IpAddr],
    plan: &IcePlan,
) -> Result<(Vec<DirectSocket>, Vec<RTCIceCandidateInit>), Fault> {
    let mut sockets = Vec::new();
    let mut candidates = Vec::new();
    for ip in interfaces {
        let socket = UdpSocket::bind(SocketAddr::new(*ip, 0)).await?;
        let local = socket.local_addr()?;
        let host = CandidateHostConfig {
            base_config: candidate(local),
            ..Default::default()
        }
        .new_candidate_host()?;
        candidates.push(RTCIceCandidate::from(&host).to_json()?);
        let mut reflexive = None;
        if let Some(target) = &plan.reflexive
            && let Ok(Ok(public)) = timeout(STUN_DEADLINE, stun(target, &socket, local)).await
            && public != local
        {
            let srflx = CandidateServerReflexiveConfig {
                base_config: candidate(public),
                rel_addr: local.ip().to_string(),
                rel_port: local.port(),
                ..Default::default()
            }
            .new_candidate_server_reflexive()?;
            let mut candidate = RTCIceCandidate::from(&srflx).to_json()?;
            candidate.url = Some(target.url.clone());
            candidates.push(candidate);
            reflexive = Some(public);
        }
        sockets.push(DirectSocket {
            socket,
            local,
            reflexive,
        });
    }
    Ok((sockets, candidates))
}

pub(super) fn candidate(address: SocketAddr) -> CandidateConfig {
    CandidateConfig {
        network: "udp".into(),
        address: address.ip().to_string(),
        port: address.port(),
        component: 1,
        ..Default::default()
    }
}

async fn stun(
    target: &StunTarget,
    socket: &UdpSocket,
    local: SocketAddr,
) -> Result<SocketAddr, Fault> {
    let server = lookup_host((target.host.as_str(), target.port))
        .await?
        .find(|addr| addr.is_ipv4() == local.is_ipv4())
        .ok_or("no STUN address for interface")?;
    let mut client = Client::new(
        ClientConfig {
            stun_serv_addr: server.to_string(),
            local_addr: local,
            ..Default::default()
        },
        crypto::default_provider()?,
    )?;
    let transaction = client.send_binding_request(Instant::now())?;
    let mut worker = [0; 2_048];
    loop {
        while let Some(packet) = client.poll_write() {
            socket.send_to(&packet.message, server).await?;
        }
        while let Some(event) = client.poll_event() {
            match event {
                Event::BindingResponse(id, address) if id == transaction => return Ok(address),
                Event::BindingError(id, error) if id == transaction => return Err(error.into()),
                Event::TransactionTimeout(id) if id == transaction => {
                    return Err("STUN binding timed out".into());
                }
                _ => {}
            }
        }
        let deadline = client
            .poll_timeout()
            .unwrap_or_else(|| Instant::now() + STUN_DEADLINE);
        tokio::select! {
            result = socket.recv_from(&mut worker) => {
                let (size, from) = result?;
                if from == server {
                    client.handle_read(datagram(local, from, &worker[..size]))?;
                }
            }
            _ = sleep_until(deadline.into()) => client.handle_timeout(Instant::now())?,
        }
    }
}

pub(super) fn datagram(local: SocketAddr, peer: SocketAddr, payload: &[u8]) -> TaggedBytesMut {
    TaggedBytesMut {
        now: Instant::now(),
        transport: TransportContext {
            local_addr: local,
            peer_addr: peer,
            ecn: None,
            transport_protocol: TransportProtocol::UDP,
        },
        message: BytesMut::from(payload),
    }
}

pub(super) async fn write_udp(
    sockets: &[DirectSocket],
    packet: TaggedBytesMut,
) -> Result<(), Fault> {
    let source = packet.transport.local_addr;
    let socket = sockets
        .iter()
        .find(|socket| socket.local == source || socket.reflexive == Some(source))
        .ok_or("missing local ICE socket")?;
    socket
        .socket
        .send_to(&packet.message, packet.transport.peer_addr)
        .await?;
    Ok(())
}

pub(super) async fn read_udp(
    sockets: &[DirectSocket],
    buffer: &mut [u8],
    next: &mut usize,
) -> io::Result<TaggedBytesMut> {
    poll_fn(|cx| {
        for offset in 0..sockets.len() {
            let index = (*next + offset) % sockets.len();
            let socket = &sockets[index];
            let mut packet = ReadBuf::new(buffer);
            if let Poll::Ready(result) = socket.socket.poll_recv_from(cx, &mut packet) {
                *next = (index + 1) % sockets.len();
                return Poll::Ready(
                    result.map(|from| datagram(socket.local, from, packet.filled())),
                );
            }
        }
        Poll::Pending
    })
    .await
}
