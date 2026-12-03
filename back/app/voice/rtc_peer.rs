//! Browser peer driven by the official Sans-I/O RTC core. The existing browser
//! supervisor still owns authorization, signalling attempts and local closure.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use rtc::{
    ice::mdns::MulticastDnsMode,
    interceptor::Registry,
    media_stream::MediaStreamTrack,
    peer_connection::{
        RTCPeerConnection, RTCPeerConnectionBuilder,
        configuration::{
            RTCConfigurationBuilder, RTCIceTransportPolicy,
            interceptor_registry::register_default_interceptors,
            media_engine::{MIME_TYPE_OPUS, MediaEngine},
            setting_engine::SettingEngineBuilder,
        },
        event::{RTCPeerConnectionEvent, RTCTrackEvent},
        message::{RTCMessage, TaggedRTCMessage},
        sdp::RTCSessionDescription,
        state::RTCPeerConnectionState,
        transport::RTCIceCandidateInit,
    },
    rtp::{header::Header, packet::Packet},
    rtp_transceiver::{
        RTCRtpSenderId,
        rtp_sender::{
            RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
            RtpCodecKind,
        },
    },
    sansio::Protocol,
    shared::{TaggedBytesMut, TransportProtocol},
    turn::client::Event,
};
use tokio::{
    sync::{Mutex, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{sleep_until, timeout},
};

use crate::{
    browser_supervisor::{
        Answer, Binding, Candidate, Guard, Offer, Peer, Rejection, Started, Supervisor,
    },
    rtc_ice::{
        DirectSocket, Fault, IcePlan, check_interfaces, datagram, gather_udp, read_udp, write_udp,
    },
    rtc_media::{self, IncomingOpus, MediaChannels, MediaEndpoint, MediaState, OutgoingOpus},
    rtc_turn_io::Relay,
};

const CONNECT_DEADLINE: Duration = Duration::from_secs(12);
const DATAGRAM_DEADLINE: Duration = Duration::from_millis(250);
const IDLE_WAKE: Duration = Duration::from_secs(10);
const MAX_PERMISSION_PEERS: usize = 64;
const MAX_PENDING_PER_PEER: usize = 8;
const MAX_REMOTE_CANDIDATES: usize = 256;
const MAX_INCOMING_PAYLOAD: usize = 4_096;
const MAX_FULL_INPUT: u8 = 8;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum LocalRoutes {
    /// The historical peer may use a direct path even when an authenticated
    /// relay must be present in its answer.
    All,
    RelayOnly,
}

pub struct Configuration {
    pub interfaces: Vec<IpAddr>,
    pub ice: IcePlan,
    pub routes: LocalRoutes,
    pub require_relay: bool,
}

pub struct BrowserCall {
    pub signalling: Started,
    pub media: MediaEndpoint,
}

/// This API has no HTTP surface. Its caller supplies the existing live guard.
/// The returned endpoint is inseparable from this attempt: no packet reaches a
/// broker before the supervisor has accepted the answer and rechecked admission.
pub async fn start(
    supervisor: &Supervisor,
    binding: Binding,
    offer: Offer,
    guard: impl Guard,
    config: Configuration,
) -> Result<BrowserCall, Rejection> {
    check_interfaces(&config.interfaces).map_err(|_| Rejection::Internal)?;
    if (config.require_relay || config.routes == LocalRoutes::RelayOnly) && !config.ice.has_relay()
    {
        return Err(Rejection::MissingRelay);
    }
    let (media, channels) = rtc_media::channel();
    let (activate, activated) = oneshot::channel();
    let signalling = supervisor
        .start(binding.clone(), offer, guard, move || {
            Ok(BrowserPeer::new(config, channels, activated))
        })
        .await?;
    if activate.send(()).is_err() {
        // The worker has already finished, so do not return a stale endpoint.
        let _ = supervisor.stop(&binding, &signalling.call.call_id).await;
        return Err(Rejection::PeerEnded);
    }
    Ok(BrowserCall { signalling, media })
}

type Reply = oneshot::Sender<Result<(), &'static str>>;
type CandidateCommand = (RTCIceCandidateInit, Reply);

struct Runtime {
    stop: watch::Sender<bool>,
    commands: mpsc::Sender<CandidateCommand>,
    task: JoinHandle<()>,
}

struct BrowserPeer {
    setup: Mutex<Option<(Configuration, MediaChannels, oneshot::Receiver<()>)>>,
    worker: Mutex<Option<Runtime>>,
    ended: watch::Sender<bool>,
}

impl BrowserPeer {
    fn new(config: Configuration, media: MediaChannels, activation: oneshot::Receiver<()>) -> Self {
        Self {
            setup: Mutex::new(Some((config, media, activation))),
            worker: Mutex::new(None),
            ended: watch::channel(false).0,
        }
    }
}

impl Peer for BrowserPeer {
    type Error = Fault;

    async fn negotiate(&self, offer: Offer) -> Result<Answer, Fault> {
        let (config, mut media, mut activation) = self
            .setup
            .lock()
            .await
            .take()
            .ok_or("RTC setup already consumed")?;
        let (stop, mut closing) = watch::channel(false);
        let (commands, mut work) = mpsc::channel(8);
        let (answer_out, answer) = oneshot::channel();
        let ended = self.ended.clone();
        let mut current = self.worker.lock().await;
        let task = tokio::spawn(async move {
            let mut answer_out = Some(answer_out);
            let result = drive(
                config,
                offer,
                &mut answer_out,
                &mut work,
                &mut closing,
                &mut media,
                &mut activation,
            )
            .await;
            if let Some(answer) = answer_out {
                let _ = answer.send(result.and(Err("browser peer closed before answer".into())));
            }
            media.state.send_replace(MediaState::Ended);
            ended.send_replace(true);
        });
        *current = Some(Runtime {
            stop,
            commands,
            task,
        });
        drop(current);
        Ok(Answer {
            sdp: answer.await??,
        })
    }

    async fn add_candidate(&self, candidate: Candidate) -> Result<(), Fault> {
        let commands = self
            .worker
            .lock()
            .await
            .as_ref()
            .map(|worker| worker.commands.clone())
            .ok_or("no live browser peer")?;
        let (reply, accepted) = oneshot::channel();
        commands
            .send((
                RTCIceCandidateInit {
                    candidate: candidate.value.unwrap_or_default(),
                    sdp_mid: candidate.mid,
                    sdp_mline_index: candidate.line,
                    ..Default::default()
                },
                reply,
            ))
            .await?;
        accepted.await??;
        Ok(())
    }

    async fn ended(&self) {
        let _ = self.ended.subscribe().wait_for(|ended| *ended).await;
    }

    async fn close(&self) {
        if let Some(worker) = self.worker.lock().await.take() {
            worker.stop.send_replace(true);
            // This task owns every socket, media queue and timer. Even a
            // panicked worker has dropped them by the time join returns.
            let _ = worker.task.await;
        }
    }
}

struct Network {
    direct: Vec<DirectSocket>,
    relay: Option<Relay>,
    permissions: HashSet<SocketAddr>,
    pending: HashMap<SocketAddr, VecDeque<TaggedBytesMut>>,
    next_udp_socket: usize,
}

/// SRTP protects the payload but leaves the RTP fixed header available for
/// demux. Match the exact outgoing final packet, not any traffic flushed by
/// an ICE/TURN tick. This identity never leaves the local peer.
struct FinalPacket {
    generation: u64,
    sequence: u16,
    timestamp: u32,
    ssrc: u32,
    payload: u8,
    submitted: bool,
}

impl FinalPacket {
    fn observe(&mut self, data: &[u8]) {
        self.submitted |= data.len() >= 12
            && data[0] >> 6 == 2
            && data[1] & 0x7f == self.payload
            && data[2..4] == self.sequence.to_be_bytes()
            && data[4..8] == self.timestamp.to_be_bytes()
            && data[8..12] == self.ssrc.to_be_bytes();
    }
}

impl Network {
    fn new() -> Self {
        Self {
            direct: Vec::new(),
            relay: None,
            permissions: HashSet::new(),
            pending: HashMap::new(),
            next_udp_socket: 0,
        }
    }

    fn handle_turn(
        &mut self,
        peer: &mut RTCPeerConnection,
        final_packet: &mut Option<FinalPacket>,
    ) -> Result<(), Fault> {
        let Some(relay) = &mut self.relay else {
            return Ok(());
        };
        let address = relay.address.ok_or("no allocated TURN route")?;
        while let Some(event) = relay.client.poll_event() {
            match event {
                Event::DataIndicationOrChannelData(_, remote, data) => {
                    // A malformed media datagram is not proof of a terminal
                    // transport. ICE consent, DTLS state and socket IO own that.
                    let _ = peer.handle_read(datagram(address, remote, &data));
                }
                Event::CreatePermissionResponse(_, destination) => {
                    self.permissions.insert(destination);
                    if let Some(packets) = self.pending.remove(&destination) {
                        for packet in packets {
                            relay.client.relay(address)?.send_to(
                                Instant::now(),
                                &packet.message,
                                destination,
                            )?;
                            if let Some(final_packet) = final_packet {
                                final_packet.observe(&packet.message);
                            }
                        }
                    }
                }
                Event::CreatePermissionError(_, error) => return Err(error.into()),
                _ => {}
            }
        }
        Ok(())
    }

    async fn write(
        &mut self,
        peer: &mut RTCPeerConnection,
        final_packet: &mut Option<FinalPacket>,
    ) -> Result<(), Fault> {
        while let Some(packet) = peer.poll_write() {
            if packet.transport.transport_protocol != TransportProtocol::UDP {
                return Err("unsupported direct ICE transport".into());
            }
            let local = packet.transport.local_addr;
            let destination = packet.transport.peer_addr;
            if let Some(relay) = &mut self.relay
                && relay.address == Some(local)
            {
                if self.permissions.contains(&destination) {
                    relay
                        .client
                        .relay(local)?
                        .send_to(packet.now, &packet.message, destination)?;
                    if let Some(final_packet) = final_packet {
                        final_packet.observe(&packet.message);
                    }
                } else {
                    if !self.pending.contains_key(&destination)
                        && self.pending.len() + self.permissions.len() >= MAX_PERMISSION_PEERS
                    {
                        return Err("too many TURN peers for one browser call".into());
                    }
                    let pending = self.pending.entry(destination).or_default();
                    if pending.is_empty() {
                        relay
                            .client
                            .relay(local)?
                            .create_permission(Instant::now(), destination)?;
                    }
                    if pending.len() < MAX_PENDING_PER_PEER {
                        pending.push_back(packet);
                    }
                }
            } else {
                if let Some(final_packet) = final_packet {
                    final_packet.observe(&packet.message);
                }
                timeout(DATAGRAM_DEADLINE, write_udp(&self.direct, packet)).await??;
            }
        }
        if let Some(relay) = &mut self.relay {
            relay.write().await?;
            if final_packet.as_ref().is_some_and(|packet| packet.submitted) {
                relay.flush_terminal_media().await?;
            }
        }
        Ok(())
    }

    fn next_timer(&mut self, peer: &mut RTCPeerConnection) -> Instant {
        [
            peer.poll_timeout(),
            self.relay
                .as_mut()
                .and_then(|relay| relay.client.poll_timeout()),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or_else(|| Instant::now() + IDLE_WAKE)
    }
}

struct Audio {
    sender: RTCRtpSenderId,
    sequence: u16,
    timestamp: u32,
    full_input: u8,
}

impl Audio {
    fn send(
        &mut self,
        peer: &mut RTCPeerConnection,
        outgoing: OutgoingOpus,
    ) -> Result<Option<FinalPacket>, Fault> {
        let mut sender = peer.rtp_sender(self.sender).ok_or("missing Opus sender")?;
        let current = sender.get_parameters();
        let payload = current
            .rtp_parameters
            .codecs
            .iter()
            .find(|codec| {
                codec
                    .rtp_codec
                    .mime_type
                    .eq_ignore_ascii_case(MIME_TYPE_OPUS)
            })
            .map(|codec| codec.payload_type)
            .ok_or("no negotiated outgoing Opus codec")?;
        let ssrc = sender
            .track()
            .ssrcs()
            .last()
            .ok_or("missing Opus sender SSRC")?;
        let header = Header {
            version: 2,
            sequence_number: self.sequence,
            timestamp: self.timestamp,
            marker: outgoing.marker,
            payload_type: payload,
            ssrc,
            ..Default::default()
        };
        let terminal = outgoing.terminal.then_some(FinalPacket {
            generation: outgoing.generation,
            sequence: self.sequence,
            timestamp: self.timestamp,
            ssrc,
            payload,
            submitted: false,
        });
        sender.write_rtp(
            Instant::now(),
            Packet {
                header,
                payload: outgoing.payload,
            },
        )?;
        self.sequence = self.sequence.wrapping_add(1);
        self.timestamp = self
            .timestamp
            .wrapping_add(u32::from(outgoing.duration_48khz));
        Ok(terminal)
    }

    fn receive(&mut self, media: &MediaChannels, packet: Packet) -> Result<(), Fault> {
        if packet.payload.is_empty() || packet.payload.len() > MAX_INCOMING_PAYLOAD {
            return Ok(());
        }
        let next = IncomingOpus {
            timestamp: packet.header.timestamp,
            sequence: packet.header.sequence_number,
            marker: packet.header.marker,
            payload: packet.payload,
        };
        match media.incoming.try_send(next) {
            Ok(()) => {
                self.full_input = 0;
                media.state.send_if_modified(|state| {
                    if *state == MediaState::Receiving {
                        false
                    } else {
                        *state = MediaState::Receiving;
                        true
                    }
                });
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.full_input += 1;
                if self.full_input >= MAX_FULL_INPUT {
                    return Err("encoded media consumer stalled".into());
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                return Err("encoded media owner ended".into());
            }
        }
        Ok(())
    }
}

fn rtc(
    config: &Configuration,
    offer: RTCSessionDescription,
    gathered: Vec<RTCIceCandidateInit>,
) -> Result<(RTCPeerConnection, Audio, String), Fault> {
    let mut ice = RTCConfigurationBuilder::new().with_ice_transport_policy(match config.routes {
        LocalRoutes::All => RTCIceTransportPolicy::All,
        LocalRoutes::RelayOnly => RTCIceTransportPolicy::Relay,
    });
    if let Some(target) = &config.ice.relay {
        ice = ice.with_ice_servers(vec![target.settings.clone()]);
    }
    let settings = SettingEngineBuilder::new()
        .with_multicast_dns_mode(MulticastDnsMode::Disabled)
        .build();
    let codec = RTCRtpCodec {
        mime_type: MIME_TYPE_OPUS.to_string(),
        clock_rate: 48_000,
        channels: 2,
        sdp_fmtp_line: String::new(),
        rtcp_feedback: vec![],
    };
    let mut media = MediaEngine::default();
    media.register_codec(
        RTCRtpCodecParameters {
            rtp_codec: codec.clone(),
            payload_type: 111,
            ..Default::default()
        },
        RtpCodecKind::Audio,
    )?;
    let registry = register_default_interceptors(Registry::new(), &mut media)?;
    let now = Instant::now();
    let mut peer = RTCPeerConnectionBuilder::new()
        .with_configuration(ice.build())
        .with_setting_engine(settings)
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .build(now)?;
    let mut entropy = [0; 10];
    SystemRandom::new()
        .fill(&mut entropy)
        .map_err(|_| "RTC entropy unavailable")?;
    let ssrc = u32::from_be_bytes(entropy[..4].try_into()?).max(1);
    let sequence = u16::from_be_bytes(entropy[4..6].try_into()?);
    let timestamp = u32::from_be_bytes(entropy[6..10].try_into()?);
    let sender = peer.add_track(MediaStreamTrack::new(
        "voice".into(),
        "voice-opus".into(),
        "voice".into(),
        RtpCodecKind::Audio,
        vec![RTCRtpEncodingParameters {
            rtp_coding_parameters: RTCRtpCodingParameters {
                ssrc: Some(ssrc),
                ..Default::default()
            },
            codec,
            ..Default::default()
        }],
    ))?;
    peer.set_remote_description(now, offer)?;
    let answer = peer.create_answer(None)?;
    peer.set_local_description(now, answer)?;
    for candidate in gathered {
        peer.add_local_candidate(candidate)?;
    }
    peer.add_local_candidate(RTCIceCandidateInit::default())?;
    let answer = peer.local_description().ok_or("no local RTC answer")?.sdp;
    Ok((
        peer,
        Audio {
            sender,
            sequence,
            timestamp,
            full_input: 0,
        },
        answer,
    ))
}

#[derive(Default)]
struct RemoteIce {
    seen: HashSet<[u8; 32]>,
    ended: bool,
}

impl RemoteIce {
    fn key(candidate: &str) -> [u8; 32] {
        let value = candidate.strip_prefix("candidate:").unwrap_or(candidate);
        digest::digest(&digest::SHA256, value.as_bytes())
            .as_ref()
            .try_into()
            .expect("SHA256 has a fixed length")
    }

    fn accept(
        &mut self,
        peer: &mut RTCPeerConnection,
        candidate: RTCIceCandidateInit,
    ) -> Result<(), &'static str> {
        if self.ended {
            return Ok(());
        }
        if candidate.candidate.is_empty() {
            self.ended = true;
            return Ok(());
        }
        let key = Self::key(&candidate.candidate);
        if self.seen.contains(&key) {
            return Ok(());
        }
        if self.seen.len() >= MAX_REMOTE_CANDIDATES {
            return Err("too many remote ICE candidates");
        }
        peer.add_remote_candidate(candidate)
            .map_err(|_| "browser ICE candidate rejected")?;
        self.seen.insert(key);
        Ok(())
    }
}

fn audio_offer(sdp: String) -> Result<(RTCSessionDescription, RemoteIce), Fault> {
    let offer = RTCSessionDescription::offer(sdp)?;
    let parsed = offer.unmarshal()?;
    let mut media = parsed
        .media_descriptions
        .iter()
        .filter(|section| section.media_name.port.value != 0);
    let audio = media
        .next()
        .filter(|section| section.media_name.media == "audio")
        .ok_or("a single active browser audio track is required")?;
    if media.next().is_some() {
        return Err("a single active browser audio track is required".into());
    }
    let mut remote = RemoteIce::default();
    let attributes = parsed.attributes.iter().chain(
        parsed
            .media_descriptions
            .iter()
            .flat_map(|section| &section.attributes),
    );
    for attribute in attributes {
        if attribute.key == "candidate"
            && let Some(candidate) = &attribute.value
        {
            if candidate.len() > 16_384 {
                return Err("browser ICE candidate too large".into());
            }
            remote.seen.insert(RemoteIce::key(candidate));
            if remote.seen.len() > MAX_REMOTE_CANDIDATES {
                return Err("too many remote ICE candidates".into());
            }
        }
    }
    remote.ended = parsed
        .attributes
        .iter()
        .chain(&audio.attributes)
        .any(|attribute| attribute.key == "end-of-candidates");
    Ok((offer, remote))
}

async fn media_loop(
    network: &mut Network,
    peer: &mut RTCPeerConnection,
    audio: &mut Audio,
    media: &mut MediaChannels,
    activate: &mut oneshot::Receiver<()>,
    commands: &mut mpsc::Receiver<CandidateCommand>,
    stop: &mut watch::Receiver<bool>,
    remote_ice: &mut RemoteIce,
) -> Result<(), Fault> {
    let mut active = false;
    let mut connected = false;
    let mut remote_track = None;
    let mut pending = None::<OutgoingOpus>;
    let mut final_packet = None::<FinalPacket>;
    let mut next_play = Instant::now();
    let mut relay_buffer = [0; 16_384];
    let mut datagram_buffer = [0; 16_384];
    loop {
        if *stop.borrow() {
            return Ok(());
        }
        network.handle_turn(peer, &mut final_packet)?;
        while let Some(event) = peer.poll_event() {
            match event {
                RTCPeerConnectionEvent::OnConnectionStateChangeEvent(
                    RTCPeerConnectionState::Connected,
                ) => {
                    connected = true;
                    if active {
                        media.state.send_replace(MediaState::Connected);
                    }
                }
                RTCPeerConnectionEvent::OnConnectionStateChangeEvent(
                    RTCPeerConnectionState::Failed
                    | RTCPeerConnectionState::Disconnected
                    | RTCPeerConnectionState::Closed,
                ) => return Ok(()),
                RTCPeerConnectionEvent::OnTrack(RTCTrackEvent::OnOpen(opened)) => {
                    if let Some(mut receiver) = peer.rtp_receiver(opened.receiver_id)
                        && receiver.track().kind() == RtpCodecKind::Audio
                        && let Some(payload) = receiver
                            .get_parameters()
                            .rtp_parameters
                            .codecs
                            .iter()
                            .find(|codec| {
                                codec
                                    .rtp_codec
                                    .mime_type
                                    .eq_ignore_ascii_case(MIME_TYPE_OPUS)
                            })
                            .map(|codec| codec.payload_type)
                    {
                        remote_track = Some((opened.track_id, payload));
                    }
                }
                RTCPeerConnectionEvent::OnTrack(RTCTrackEvent::OnClose(track))
                    if remote_track
                        .as_ref()
                        .is_some_and(|(current, _)| *current == track) =>
                {
                    return Ok(());
                }
                _ => {}
            }
        }
        while let Some(TaggedRTCMessage { message, .. }) = peer.poll_read() {
            if active
                && connected
                && let RTCMessage::RtpPacket(track, packet) = message
                && remote_track.as_ref().is_some_and(|(current, payload)| {
                    *current == track && *payload == packet.header.payload_type
                })
            {
                audio.receive(media, packet)?;
            }
        }
        tokio::select! {
            biased;
            _ = stop.wait_for(|closed| *closed) => return Ok(()),
            _ = media.incoming.closed() => return Ok(()),
            flushed = network.write(peer, &mut final_packet) => flushed?,
        }
        let playback = *media.playback.borrow_and_update();
        if final_packet
            .as_ref()
            .is_some_and(|packet| packet.generation != playback.generation || packet.submitted)
        {
            let packet = final_packet.take().expect("checked final packet");
            if packet.submitted && packet.generation == playback.generation && !*stop.borrow() {
                media.flushed.send_replace(Some(packet.generation));
            }
        }
        if pending
            .as_ref()
            .is_some_and(|frame| frame.generation != playback.generation)
        {
            pending = None;
        }
        let play = active && connected && !playback.paused && pending.is_some();
        let read_media = active && connected && pending.is_none();
        let timer = network.next_timer(peer);
        tokio::select! {
            biased;
            _ = stop.wait_for(|closed| *closed) => return Ok(()),
            _ = media.incoming.closed() => return Ok(()),
            answer = &mut *activate, if !active => {
                if answer.is_err() { return Ok(()); }
                active = true;
                if connected { media.state.send_replace(MediaState::Connected); }
            }
            latest = media.playback.changed() => {
                if latest.is_err() { return Ok(()); }
            }
            _ = sleep_until(next_play.into()), if play => {
                if let Some(frame) = pending.take() {
                    let current = *media.playback.borrow();
                    if frame.generation == current.generation && !current.paused {
                        let played = Duration::from_micros(u64::from(frame.duration_48khz) * 1_000_000 / 48_000);
                        if let Some(terminal) = audio.send(peer, frame)? {
                            final_packet = Some(terminal);
                        }
                        next_play = Instant::now() + played;
                    } else if frame.generation == current.generation {
                        pending = Some(frame);
                    }
                }
            }
            _ = sleep_until(timer.into()) => {
                let now = Instant::now();
                peer.handle_timeout(now)?;
                if let Some(relay) = &mut network.relay { relay.client.handle_timeout(now)?; }
            }
            next = media.outgoing.recv(), if read_media => {
                let Some(next) = next else { return Ok(()); };
                pending = Some(next);
            }
            command = commands.recv() => {
                let Some((candidate, reply)) = command else { return Ok(()); };
                let result = remote_ice.accept(peer, candidate);
                let _ = reply.send(result);
            }
            input = read_udp(&network.direct, &mut datagram_buffer, &mut network.next_udp_socket), if !network.direct.is_empty() => {
                let _ = peer.handle_read(input?);
            }
            input = async { network.relay.as_mut().expect("checked relay").read(&mut relay_buffer).await }, if network.relay.is_some() => {
                input?;
            }
        }
    }
}

async fn drive(
    config: Configuration,
    offer: Offer,
    answer: &mut Option<oneshot::Sender<Result<String, Fault>>>,
    commands: &mut mpsc::Receiver<CandidateCommand>,
    stop: &mut watch::Receiver<bool>,
    media: &mut MediaChannels,
    activation: &mut oneshot::Receiver<()>,
) -> Result<(), Fault> {
    let (offer, mut remote_ice) = audio_offer(offer.sdp)?;
    let mut network = Network::new();
    let result = async {
        let mut candidates = Vec::new();
        // The operation may be cancelled during setup. Keep the allocated
        // resource in the worker so the same finalizer still owns it.
        let gathering = async {
            if let Some(target) = &config.ice.relay {
                let mut buffer = [0; 16_384];
                network.relay = Some(Relay::open(target, &config.interfaces).await?);
                let relay = network.relay.as_mut().ok_or("missing TURN socket")?;
                candidates.push(relay.allocate(target, &mut buffer).await?);
            }
            if config.routes == LocalRoutes::All {
                let (direct, discovered) = gather_udp(&config.interfaces, &config.ice).await?;
                network.direct = direct;
                candidates.extend(discovered);
            }
            Ok::<(), Fault>(())
        };
        tokio::select! {
            biased;
            _ = stop.wait_for(|closed| *closed) => return Ok(()),
            _ = media.incoming.closed() => return Ok(()),
            result = timeout(CONNECT_DEADLINE, gathering) => result??,
        }
        let (mut peer, mut audio, sdp) = rtc(&config, offer, candidates)?;
        answer
            .take()
            .ok_or("answer already published")?
            .send(Ok(sdp))
            .map_err(|_| "answer abandoned")?;
        let result = media_loop(
            &mut network,
            &mut peer,
            &mut audio,
            media,
            activation,
            commands,
            stop,
            &mut remote_ice,
        )
        .await;
        let _ = peer.close();
        result
    }
    .await;
    if let Some(relay) = network.relay.take() {
        relay.close().await;
    }
    drop(network);
    result
}

#[cfg(test)]
#[path = "rtc_peer_tests.rs"]
mod tests;
