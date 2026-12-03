use std::{io::ErrorKind, net::Ipv4Addr};

use bytes::Bytes;
use tokio::{net::UdpSocket, time::sleep};

use super::*;
use crate::{
    browser_supervisor::Timing,
    rtc_ice::{Server, TurnTransport},
    rtc_media::MediaError,
};

fn server(url: &str) -> Server {
    Server {
        url: url.into(),
        username: Some("synthetic:17".into()),
        credential: Some("synthetic-credential".into()),
    }
}

#[test]
fn selected_turns_keeps_secure_defaults_and_does_not_consider_a_later_plaintext_server() {
    let plan = IcePlan::from_ordered_servers(vec![
        server("stun:first.invalid"),
        server("turns:secure.invalid"),
        server("turn:alternate.invalid?transport=tcp"),
    ])
    .unwrap();
    let relay = plan.relay.unwrap();
    assert_eq!(relay.host, "secure.invalid");
    assert_eq!(relay.port, 5349);
    assert_eq!(relay.transport, TurnTransport::Tls);
    assert_eq!(relay.settings.urls, ["turns:secure.invalid"]);

    let plan = IcePlan::from_ordered_servers(vec![
        server("turn:udp.invalid"),
        server("turns:alternate.invalid"),
    ])
    .unwrap();
    let relay = plan.relay.unwrap();
    assert_eq!(relay.transport, TurnTransport::Udp);
    assert_eq!(relay.port, 3478);
}

#[tokio::test]
async fn media_generation_rejects_late_packets_and_does_not_advance_a_stale_control() {
    let (endpoint, mut channels) = rtc_media::channel();
    endpoint.set_paused(0, true).unwrap();
    let before = OutgoingOpus::new(0, 960, false, Bytes::from_static(&[0x01])).unwrap();
    assert_eq!(endpoint.interrupt().unwrap(), 1);
    assert_eq!(
        endpoint.send(before).await,
        Err(MediaError::StaleGeneration)
    );
    assert_eq!(
        endpoint.set_paused(0, false),
        Err(MediaError::StaleGeneration)
    );
    assert!(channels.playback.borrow().paused);
    assert_eq!(channels.playback.borrow().generation, 1);
    endpoint.set_paused(1, false).unwrap();
    let updated = OutgoingOpus::new(1, 960, false, Bytes::from_static(&[0x01])).unwrap();
    endpoint.send(updated).await.unwrap();
    assert_eq!(channels.outgoing.recv().await.unwrap().generation, 1);
}

#[tokio::test]
async fn terminal_queue_marker_is_not_a_write_receipt_and_a_late_receipt_is_not_inherited() {
    let (endpoint, mut channels) = rtc_media::channel();
    let end = OutgoingOpus::new(0, 960, false, Bytes::from_static(&[0x01]))
        .unwrap()
        .last_in_generation();
    endpoint.send(end).await.unwrap();
    let consumed = channels.outgoing.recv().await.unwrap();
    assert!(consumed.terminal && !consumed.marker);
    assert!(!endpoint.playback_receipt(0));
    channels.flushed.send_replace(Some(0));
    assert!(endpoint.playback_receipt(0));
    assert_eq!(endpoint.interrupt().unwrap(), 1);
    assert!(!endpoint.playback_receipt(0));
    assert!(!endpoint.playback_receipt(1));
    channels.flushed.send_replace(Some(0));
    assert!(!endpoint.playback_receipt(1));
    channels.flushed.send_replace(Some(1));
    assert!(endpoint.playback_receipt(1));
}

#[test]
fn terminal_rtp_identity_ignores_control_and_other_media() {
    let mut stamp = FinalPacket {
        generation: 1,
        sequence: 17,
        timestamp: 960,
        ssrc: 2,
        payload: 111,
        submitted: false,
    };
    let authentic = [0x80, 0x80 | 111, 0, 17, 0, 0, 3, 192, 0, 0, 0, 2];
    for (index, value) in [(0, 0), (1, 200), (3, 16), (7, 191), (11, 3)] {
        let mut unrelated = authentic;
        unrelated[index] = value;
        stamp.observe(&unrelated);
        assert!(!stamp.submitted);
    }
    stamp.observe(&authentic[..11]);
    assert!(!stamp.submitted);
    stamp.observe(&authentic);
    assert!(stamp.submitted);
}

struct Live;
impl Guard for Live {
    async fn allows(&self, _: &Binding) -> bool {
        true
    }
    fn admits_answer(&self, answer: &Answer) -> bool {
        answer
            .sdp
            .lines()
            .any(|line| line.starts_with("a=candidate:") && line.contains(" typ host"))
    }
}

fn browser_offer() -> Offer {
    offer_with_tracks(&[RtpCodecKind::Audio])
}

fn offer_with_tracks(tracks: &[RtpCodecKind]) -> Offer {
    let mut media = MediaEngine::default();
    media.register_default_codecs().unwrap();
    let mut peer = RTCPeerConnectionBuilder::new()
        .with_media_engine(media)
        .build(Instant::now())
        .unwrap();
    for kind in tracks {
        peer.add_transceiver_from_kind(*kind, None).unwrap();
    }
    let description = peer.create_offer(None).unwrap();
    Offer {
        sdp: description.sdp,
        language: "en".into(),
    }
}

#[test]
fn unsupported_video_or_additional_audio_tracks_do_not_enter_network_setup() {
    assert!(audio_offer(browser_offer().sdp).is_ok());
    for tracks in [
        [RtpCodecKind::Audio, RtpCodecKind::Video],
        [RtpCodecKind::Audio, RtpCodecKind::Audio],
    ] {
        assert!(audio_offer(offer_with_tracks(&tracks).sdp).is_err());
    }
}

#[test]
fn remote_ice_is_bounded_across_offer_and_trickle_and_end_is_terminal() {
    use std::fmt::Write as _;
    let mut offer = browser_offer().sdp;
    for index in 0..MAX_REMOTE_CANDIDATES {
        write!(
            offer,
            "a=candidate:f{index} 1 udp 100 127.0.0.1 39000 typ host\r\n"
        )
        .unwrap();
    }
    let (_, mut remote) = audio_offer(offer.clone()).unwrap();
    assert_eq!(remote.seen.len(), MAX_REMOTE_CANDIDATES);
    let mut peer = RTCPeerConnectionBuilder::new()
        .build(Instant::now())
        .unwrap();
    let candidate = |foundation: &str| RTCIceCandidateInit {
        candidate: format!("candidate:{foundation} 1 udp 100 127.0.0.1 39000 typ host"),
        ..Default::default()
    };
    assert_eq!(remote.accept(&mut peer, candidate("f0")), Ok(()));
    assert_eq!(
        remote.accept(&mut peer, candidate("extra")),
        Err("too many remote ICE candidates")
    );
    remote
        .accept(&mut peer, RTCIceCandidateInit::default())
        .unwrap();
    remote.accept(&mut peer, candidate("extra")).unwrap();
    assert_eq!(remote.seen.len(), MAX_REMOTE_CANDIDATES);

    offer.push_str("a=candidate:extra 1 udp 100 127.0.0.1 39000 typ host\r\n");
    assert!(audio_offer(offer).is_err());
}

#[tokio::test]
async fn dropping_media_owner_stops_real_udp_and_allows_only_a_fresh_attempt() {
    let supervisor = Supervisor::new(Timing {
        signalling: Duration::from_secs(2),
        check_interval: Duration::from_millis(50),
        check_deadline: Duration::from_millis(100),
        stop_receipt: Duration::from_secs(1),
    });
    let binding = Binding::new(1, 2, 3, "synthetic-rtc-room", "synthetic-rtc-external").unwrap();
    let config = || Configuration {
        interfaces: vec![Ipv4Addr::LOCALHOST.into()],
        ice: IcePlan::from_ordered_servers(vec![]).unwrap(),
        routes: LocalRoutes::All,
        require_relay: false,
    };
    let call = start(
        &supervisor,
        binding.clone(),
        browser_offer(),
        Live,
        config(),
    )
    .await
    .unwrap();
    let former = call.signalling.call.call_id;
    let address = call
        .signalling
        .answer
        .sdp
        .lines()
        .find_map(|line| {
            let fields: Vec<_> = line
                .strip_prefix("a=candidate:")?
                .split_ascii_whitespace()
                .collect();
            (fields.get(4) == Some(&"127.0.0.1")).then(|| format!("127.0.0.1:{}", fields[5]))
        })
        .unwrap();
    assert_eq!(
        UdpSocket::bind(&address).await.err().unwrap().kind(),
        ErrorKind::AddrInUse
    );
    assert_eq!(
        start(
            &supervisor,
            binding.clone(),
            browser_offer(),
            Live,
            config()
        )
        .await
        .err(),
        Some(Rejection::Busy)
    );
    drop(call.media);
    timeout(Duration::from_secs(1), async {
        while supervisor.active(&binding).is_some() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(UdpSocket::bind(&address).await.is_ok());
    let next = start(
        &supervisor,
        binding.clone(),
        browser_offer(),
        Live,
        config(),
    )
    .await
    .unwrap();
    assert_ne!(next.signalling.call.call_id, former);
    assert_eq!(
        supervisor
            .candidates(
                &binding,
                &former,
                vec![Candidate {
                    value: None,
                    mid: None,
                    line: None
                }]
            )
            .await,
        Err(Rejection::Gone),
    );
    assert_eq!(
        supervisor
            .stop(&binding, &next.signalling.call.call_id)
            .await,
        crate::browser_supervisor::Stop::Closed
    );
}
