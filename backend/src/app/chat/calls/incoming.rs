//! Adapters own call admission and the session lease. Reuse the native
//! peer, relay policy and audio pump after the adapter has admitted a call.
use super::network::Network;
pub(crate) use super::transport;
pub(crate) use transport::{Audio, Peer};

pub(crate) async fn answer(agent: i32, sdp: &str) -> Option<(Peer, Audio, String)> {
    let network = Network::configured(|key, default| {
        std::env::var(key).unwrap_or_else(|_| default.to_owned())
    });
    if !network.available() || agent <= 0 || sdp.is_empty() || sdp.len() > 1_000_000 {
        return None;
    }
    let servers = network.backend(&format!("agent:{agent}"));
    let (peer, local, audio) = transport::accept(sdp, servers).await.ok()?;
    match network.answer(local) {
        Ok(answer) => Some((peer, audio, answer)),
        Err(_) => {
            peer.close().await;
            None
        }
    }
}

pub(crate) async fn run(
    audio: Audio,
    session: crate::bridge::openai::realtime::Session,
) -> Result<(), crate::app::voice::realtime::Error> {
    super::audio::run(audio, session).await
}
