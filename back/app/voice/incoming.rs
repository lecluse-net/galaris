//! Negotiated media for admitted calls. Voice retains the session lease.
crate::execution_ports::execution_port! {
    types {
        type Audio;
        type Peer;
    }
    constants {}
    sync {}
    async {
        async fn offer(agent: i32) -> Option<(Peer, Audio, String)>;
        async fn answer(agent: i32, sdp: &str) -> Option<(Peer, Audio, String)>;
        async fn run(
            audio: Audio,
            session: crate::app::voice::realtime::Session,
        ) -> Result<(), crate::app::voice::realtime::Error>;
    }
}

#[cfg(test)]
pub(crate) mod transport {
    crate::execution_ports::execution_port! {
        types {
            type IceServer;
            type Error;
            type Peer;
            type Audio;
        }
        constants {}
        sync {}
        async {
            async fn offer(servers: Vec<IceServer>) -> Result<(Peer, String, Audio), Error>;
            async fn accept(sdp: &str, servers: Vec<IceServer>) -> Result<(Peer, String, Audio), Error>;
        }
    }
}

#[cfg(room_polling)]
#[derive(Clone)]
pub(crate) struct RoomPeer(pub(crate) Peer);
