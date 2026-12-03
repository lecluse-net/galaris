//! Native ownership of voice calls. Transport and inference remain ports.

pub mod browser_supervisor;
pub mod ice_deployment;
pub mod rtc_ice;
pub mod rtc_media;
pub mod rtc_pcm;
pub mod rtc_peer;
mod rtc_turn_io;
pub mod silero_vad;
pub mod standalone_voice_session;
pub mod voice_cascade;
