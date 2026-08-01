//! Fixed CamApp H.264 payload semantics for downstream tests.

use r2rtc::signaling::{H264CodecConfig, H264Payload};

/// Dynamic RTP payload type emitted by the `CamApp` adapter.
pub const PAYLOAD_TYPE: u8 = 96;
/// H.264 RTP clock rate.
pub const CLOCK_RATE: u32 = 90_000;
/// Profile derived from the fixed SPS fixture.
pub const PROFILE_LEVEL_ID: u32 = 0x64_001f;

/// Builds one `CamApp` H.264 payload contract.
pub fn payload() -> H264Payload {
    H264Payload::annex_b(
        PAYLOAD_TYPE,
        CLOCK_RATE,
        PROFILE_LEVEL_ID,
        "Z2QAHw==".to_owned(),
        "aO4=".to_owned(),
    )
}

/// Builds the matching str0m codec configuration.
pub fn codec() -> H264CodecConfig {
    H264CodecConfig::from_payload(&payload())
}
