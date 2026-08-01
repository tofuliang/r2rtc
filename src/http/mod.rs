//! Bounded downstream HTTP signaling boundary.

mod downstream;
mod downstream_runtime;
mod downstream_source_runtime;
mod downstream_transport;
mod framing;
mod health;
mod reservation;
mod server;
mod viewer;
mod webrtc;
mod webrtc_error;

pub use downstream::{
    DownstreamAdapter, DownstreamShutdownError, MediaError, MediaFuture, MediaOwnership,
    MediaPacketFuture, MediaPacketSource, MediaSession, MediaSink, MediaSourceClosedFuture,
};
pub use server::{HttpService, serve};
pub use webrtc::{AnswerError, AnswerFuture, AnswerSdp, OfferSdp, WebRtcAnswerer};
