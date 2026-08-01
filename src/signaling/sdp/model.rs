use std::num::NonZeroU32;

use str0m::format::{Codec, CodecConfig, CodecSpec, FormatParams, PayloadParams};
use str0m::media::{Frequency, Pt};

/// A seven-bit RTP payload type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadType(u8);

impl PayloadType {
    /// Returns the payload type value.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// A nonzero RTP codec clock rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockRate(NonZeroU32);

impl ClockRate {
    /// Returns cycles per second.
    #[must_use]
    pub const fn value(self) -> u32 {
        self.0.get()
    }
}

/// H.264 sequence and picture parameter sets emitted by `cam_app`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParameterSets {
    sps: String,
    pps: String,
}

impl ParameterSets {
    /// Returns the Base64-encoded sequence parameter set.
    #[must_use]
    pub fn sps(&self) -> &str {
        &self.sps
    }

    /// Returns the Base64-encoded picture parameter set.
    #[must_use]
    pub fn pps(&self) -> &str {
        &self.pps
    }
}

/// H.264 payload contract derived from a `cam_app` Annex-B stream.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct H264Payload {
    payload_type: PayloadType,
    clock_rate: ClockRate,
    packetization_mode: u8,
    profile_level_id: u32,
    parameter_sets: ParameterSets,
}

impl H264Payload {
    /// Creates an H.264 payload contract from decoded Annex-B SPS/PPS metadata.
    #[must_use]
    pub fn annex_b(
        payload_type: u8,
        clock_rate: u32,
        profile_level_id: u32,
        sps: String,
        pps: String,
    ) -> Self {
        Self {
            payload_type: PayloadType(payload_type),
            clock_rate: ClockRate(NonZeroU32::new(clock_rate).unwrap_or(NonZeroU32::MIN)),
            packetization_mode: 1,
            profile_level_id,
            parameter_sets: ParameterSets { sps, pps },
        }
    }

    /// Returns the advertised RTP payload type.
    #[must_use]
    pub const fn payload_type(&self) -> PayloadType {
        self.payload_type
    }

    /// Returns the advertised codec clock rate.
    #[must_use]
    pub const fn clock_rate(&self) -> ClockRate {
        self.clock_rate
    }

    /// Returns the H.264 packetization mode.
    #[must_use]
    pub const fn packetization_mode(&self) -> Option<u8> {
        Some(self.packetization_mode)
    }

    /// Returns the hexadecimal profile-level-id.
    #[must_use]
    pub const fn profile_level_id(&self) -> Option<u32> {
        Some(self.profile_level_id)
    }

    /// Returns the SPS/PPS pair.
    #[must_use]
    pub const fn parameter_sets(&self) -> Option<&ParameterSets> {
        Some(&self.parameter_sets)
    }
}

/// One-payload str0m codec configuration matching a `cam_app` source.
#[derive(Debug, Clone)]
pub struct H264CodecConfig {
    codec_config: CodecConfig,
}

impl H264CodecConfig {
    /// Builds the downstream offer codec configuration for one source payload.
    #[must_use]
    pub fn from_payload(payload: &H264Payload) -> Self {
        let spec = CodecSpec {
            codec: Codec::H264,
            clock_rate: Frequency::from_nonzero(payload.clock_rate.0),
            channels: None,
            format: FormatParams {
                packetization_mode: Some(payload.packetization_mode),
                profile_level_id: Some(payload.profile_level_id),
                ..FormatParams::default()
            },
        };
        let mut params =
            PayloadParams::new(Pt::new_with_value(payload.payload_type.value()), None, spec);
        params.set_fb_nack(false);
        params.set_fb_pli(true);
        params.set_fb_fir(true);
        Self {
            codec_config: CodecConfig::new_from_payload_params(vec![params]),
        }
    }

    /// Returns the str0m codec configuration.
    #[must_use]
    pub const fn codec_config(&self) -> &CodecConfig {
        &self.codec_config
    }
}
