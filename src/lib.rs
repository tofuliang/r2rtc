#![forbid(unsafe_code)]
#![doc = "Core library for the r2rtc gateway."]

#[allow(
    clippy::mod_module_files,
    reason = "gateway/mod.rs is the application assembly owner"
)]
pub mod gateway;
#[allow(
    clippy::mod_module_files,
    reason = "http/mod.rs is the HTTP module owner"
)]
pub mod http;
pub mod limits;
#[allow(
    clippy::mod_module_files,
    reason = "media/mod.rs is the media module owner"
)]
pub mod media;
mod metric_atomic;
pub mod metrics;
#[allow(
    clippy::mod_module_files,
    reason = "session/mod.rs is the session module owner"
)]
pub mod session;
#[allow(
    clippy::mod_module_files,
    reason = "signaling/mod.rs is the signaling module owner"
)]
pub mod signaling;
#[allow(
    clippy::mod_module_files,
    reason = "webrtc/mod.rs is the WebRTC module owner"
)]
pub mod webrtc;
