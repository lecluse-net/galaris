//! SFU transport with independent publish and subscribe connections.
use super::{Audio, Direction, Error, IceServer, Peer, answer, open};
use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
use std::sync::Arc;
use webrtc::{
    data_channel::DataChannelEvent,
    media_stream::track_local::static_sample::TrackLocalStaticSample,
};

pub(super) async fn publisher(
    peer: &Peer,
    track: Arc<TrackLocalStaticSample>,
) -> Result<(), Error> {
    peer.0
        .pc
        .add_transceiver_from_track(
            track,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Sendonly,
                ..Default::default()
            }),
        )
        .await
        .map_err(|_| Error::Unavailable)?;
    let status = peer
        .0
        .pc
        .create_data_channel("status", None)
        .await
        .map_err(|_| Error::Unavailable)?;
    let stop = peer.0.events.stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _=stop.cancelled()=>{},
            _=async {
                while let Some(event)=status.poll().await {
                    match event {
                        DataChannelEvent::OnOpen => {
                            for msg in [r#"{"type":"audioOn"}"#,r#"{"type":"stoppedSpeaking"}"#,r#"{"type":"videoOff"}"#] {
                                if status.send_text(msg).await.is_err(){return;}
                            }
                        },
                        DataChannelEvent::OnClose|DataChannelEvent::OnError=>return,
                        _=>{}
                    }
                }
            }=>{}
        }
    });
    Ok(())
}

pub(crate) async fn publish(servers: Vec<IceServer>) -> Result<(Peer, String, Audio), Error> {
    let (peer, audio) = open(servers, 111, Direction::Publish).await?;
    let offer = peer
        .0
        .pc
        .create_offer(None)
        .await
        .map_err(|_| Error::Unavailable)?;
    let sdp = peer.gather(offer).await?;
    Ok((peer, sdp, audio))
}

pub(crate) async fn subscribe(
    sdp: &str,
    servers: Vec<IceServer>,
) -> Result<(Peer, String, Audio), Error> {
    answer(sdp, servers, Direction::Subscribe).await
}
