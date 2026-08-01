//! H.264 payload contracts shared by `CamApp` ingress and WebRTC egress.

mod sdp;

pub use sdp::{ClockRate, H264CodecConfig, H264Payload, ParameterSets, PayloadType};
