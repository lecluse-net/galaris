//! One negotiated Opus track per browser call. Keep network callbacks short and
//! close the driver even if the request disappears mid-negotiation.
use std::{sync::Arc, time::Duration};

use rtc::{
    ice::mdns::MulticastDnsMode,
    mdns::MulticastSocket,
    rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind},
};
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;
use webrtc::{
    media_stream::track_remote::TrackRemote,
    peer_connection::{
        MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
        RTCConfigurationBuilder, RTCIceCandidateInit, RTCIceGatheringState, RTCIceServer,
        RTCPeerConnectionState, RTCSessionDescription, SettingEngineBuilder,
    },
};

mod media;
mod split;
pub(crate) use media::Audio;
#[cfg(test)]
pub(crate) use media::pair;
pub(crate) use split::{publish, subscribe};
#[cfg(test)]
mod tests;

pub(crate) struct IceServer {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

pub(super) fn supports_turn(url: &str) -> bool {
    use rtc::ice::url::{ProtoType, SchemeType, Url};
    Url::parse_url(url)
        .is_ok_and(|server| server.scheme == SchemeType::Turn && server.proto == ProtoType::Udp)
}

impl IceServer {
    fn udp(self) -> Option<RTCIceServer> {
        // The native gatherer only handles UDP. The browser independently
        // receives the full client configuration, including TCP and TLS.
        let urls: Vec<_> = self
            .urls
            .into_iter()
            .filter(|url| url.starts_with("stun:") || supports_turn(url))
            .collect();
        (!urls.is_empty()).then(|| RTCIceServer {
            urls,
            username: self.username.unwrap_or_default(),
            credential: self.credential.unwrap_or_default(),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidOffer,
    InvalidCandidate,
    Unavailable,
    Closed,
}

#[derive(Default)]
struct Events {
    gathered: CancellationToken,
    connected: CancellationToken,
    stop: CancellationToken,
    closed: CancellationToken,
}

struct Handler {
    events: Arc<Events>,
    tracks: mpsc::Sender<Arc<dyn TrackRemote>>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.events.gathered.cancel();
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        use RTCPeerConnectionState::*;
        match state {
            Connected => self.events.connected.cancel(),
            Failed | Disconnected | Closed => self.events.stop.cancel(),
            _ => {}
        }
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let _ = self.tracks.try_send(track);
    }
}

struct Connection {
    pc: Arc<dyn PeerConnection>,
    events: Arc<Events>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.events.stop.cancel();
    }
}

#[derive(Clone)]
pub(crate) struct Peer(Arc<Connection>);

impl Peer {
    pub(crate) async fn candidate(
        &self,
        candidate: Option<&str>,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
    ) -> Result<(), Error> {
        if self.0.events.stop.is_cancelled() {
            return Err(Error::Closed);
        }
        self.0
            .pc
            .add_ice_candidate(RTCIceCandidateInit {
                candidate: candidate.unwrap_or_default().into(),
                sdp_mid,
                sdp_mline_index,
                ..Default::default()
            })
            .await
            .map_err(|_| Error::InvalidCandidate)
    }

    pub(crate) async fn connected(&self) -> bool {
        tokio::select! {
            biased;
            _ = self.0.events.stop.cancelled() => false,
            _ = self.0.events.connected.cancelled() => true,
        }
    }

    pub(crate) async fn ended(&self) {
        self.0.events.closed.cancelled().await;
    }

    pub(crate) async fn close(&self) {
        self.0.events.stop.cancel();
        self.ended().await;
    }

    async fn gather(&self, description: RTCSessionDescription) -> Result<String, Error> {
        self.0
            .pc
            .set_local_description(description)
            .await
            .map_err(|_| Error::Unavailable)?;
        tokio::select! {
            _ = self.0.events.stop.cancelled() => return Err(Error::Closed),
            result = timeout(Duration::from_secs(10), self.0.events.gathered.cancelled()) => {
                result.map_err(|_| Error::Unavailable)?;
            }
        }
        let local = self
            .0
            .pc
            .local_description()
            .await
            .ok_or(Error::Unavailable)?;
        Ok(local.sdp)
    }

    pub(crate) async fn apply_answer(&self, sdp: &str) -> Result<(), Error> {
        self.0
            .pc
            .set_remote_description(
                RTCSessionDescription::answer(sdp.to_owned()).map_err(|_| Error::InvalidOffer)?,
            )
            .await
            .map_err(|_| Error::InvalidOffer)
    }

    #[cfg(test)]
    pub(crate) async fn answer_for_test(&self, sdp: &str) {
        self.apply_answer(sdp).await.unwrap()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    Duplex,
    Publish,
    Subscribe,
}

async fn open(
    servers: Vec<IceServer>,
    payload_type: u8,
    direction: Direction,
) -> Result<(Peer, Audio), Error> {
    let events = Arc::new(Events::default());
    let (tracks, remote) = mpsc::channel(1);
    // RFC 7587 always signals a 48 kHz RTP clock and two channels, even
    // when the application side uses mono PCM at 24 kHz.
    let codec = RTCRtpCodec {
        mime_type: "audio/opus".into(),
        clock_rate: 48000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        rtcp_feedback: vec![],
    };
    let mut engine = MediaEngine::default();
    engine
        .register_codec(
            RTCRtpCodecParameters {
                rtp_codec: codec.clone(),
                payload_type,
                ..Default::default()
            },
            RtpCodecKind::Audio,
        )
        .map_err(|_| Error::Unavailable)?;
    let (track, ssrc) = media::local(codec)?;
    // The WebRTC driver fails construction if it cannot join the multicast
    // group. Isolated networks can still carry host and TURN candidates by IP.
    let mdns = if MulticastSocket::new().into_std().is_ok() {
        MulticastDnsMode::QueryOnly
    } else {
        MulticastDnsMode::Disabled
    };
    let pc = PeerConnectionBuilder::new()
        .with_media_engine(engine)
        .with_configuration(
            RTCConfigurationBuilder::default()
                .with_ice_servers(servers.into_iter().filter_map(IceServer::udp).collect())
                .build(),
        )
        .with_setting_engine(
            SettingEngineBuilder::default()
                .with_multicast_dns_mode(mdns)
                .with_include_loopback_candidate(cfg!(test))
                .build(),
        )
        .with_handler(Arc::new(Handler {
            events: events.clone(),
            tracks,
        }))
        .with_udp_addrs(vec![if cfg!(test) {
            "127.0.0.1:0"
        } else {
            "0.0.0.0:0"
        }])
        .build()
        .await
        .map_err(|_| Error::Unavailable)?;
    let pc: Arc<dyn PeerConnection> = Arc::new(pc);
    let peer = Peer(Arc::new(Connection {
        pc: pc.clone(),
        events: events.clone(),
    }));
    let (audio, playback, incoming) = media::channels(100);
    let local = track.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = events.stop.cancelled() => {},
            _ = tokio::time::sleep(Duration::from_secs(30)) => {},
            _ = events.connected.cancelled() => {
                tokio::select! {
                    _ = events.stop.cancelled() => {},
                    _ = media::receive(remote, incoming, payload_type), if direction!=Direction::Publish => {},
                    _ = media::send(local, ssrc, payload_type, playback), if direction!=Direction::Subscribe => {},
                }
            }
        }
        events.stop.cancel();
        let _ = timeout(Duration::from_secs(3), pc.close()).await;
        events.closed.cancel();
    });
    match direction {
        Direction::Duplex => {
            peer.0
                .pc
                .add_track(track)
                .await
                .map_err(|_| Error::Unavailable)?;
        }
        Direction::Publish => split::publisher(&peer, track).await?,
        Direction::Subscribe => {}
    }
    Ok((peer, audio))
}

fn opus_payload(sdp: &str, bundled: bool) -> Result<u8, Error> {
    let mut media = sdp.lines().filter(|line| line.starts_with("m="));
    let audio = media
        .next()
        .and_then(|line| line.strip_prefix("m=audio "))
        .ok_or(Error::InvalidOffer)?;
    if media.any(|m| !bundled || !(m.starts_with("m=application ") || m.starts_with("m=video ")))
        || audio.starts_with("0 ")
    {
        return Err(Error::InvalidOffer);
    }
    sdp.lines()
        .find_map(|line| {
            let (id, name) = line.strip_prefix("a=rtpmap:")?.split_once(' ')?;
            if !name.trim().eq_ignore_ascii_case("opus/48000/2")
                || !audio
                    .split_ascii_whitespace()
                    .skip(2)
                    .any(|payload| payload == id)
            {
                return None;
            }
            id.parse::<u8>().ok().filter(|id| *id <= 127)
        })
        .ok_or(Error::InvalidOffer)
}

pub(crate) async fn accept(
    sdp: &str,
    servers: Vec<IceServer>,
) -> Result<(Peer, String, Audio), Error> {
    answer(sdp, servers, Direction::Duplex).await
}

async fn answer(
    sdp: &str,
    servers: Vec<IceServer>,
    direction: Direction,
) -> Result<(Peer, String, Audio), Error> {
    let payload = opus_payload(sdp, direction == Direction::Subscribe)?;
    let offer = RTCSessionDescription::offer(sdp.to_owned()).map_err(|_| Error::InvalidOffer)?;
    let (peer, audio) = open(servers, payload, direction).await?;
    peer.0
        .pc
        .set_remote_description(offer)
        .await
        .map_err(|_| Error::InvalidOffer)?;
    let answer = peer
        .0
        .pc
        .create_answer(None)
        .await
        .map_err(|_| Error::InvalidOffer)?;
    let sdp = peer.gather(answer).await?;
    if opus_payload(&sdp, direction == Direction::Subscribe)? != payload {
        return Err(Error::InvalidOffer);
    }
    Ok((peer, sdp, audio))
}

pub(crate) async fn offer(servers: Vec<IceServer>) -> Result<(Peer, String, Audio), Error> {
    let (peer, audio) = open(servers, 111, Direction::Duplex).await?;
    let offer = peer.0.pc.create_offer(None).await.map_err(|_| Error::Unavailable)?;
    let sdp = peer.gather(offer).await?;
    Ok((peer, sdp, audio))
}

#[cfg(test)]
pub(crate) async fn offer_for_test() -> (Peer, String, Audio) {
    offer(vec![]).await.unwrap()
}
