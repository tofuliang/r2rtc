use std::sync::Arc;
use std::time::Instant;

use str0m::rtp::{SeqNo, Ssrc};
use thiserror::Error;

use crate::limits::Generation;

const DYNAMIC_PAYLOAD_TYPE_START: u8 = 96;
const DYNAMIC_PAYLOAD_TYPE_END: u8 = 127;

/// An RTP payload type from the dynamic assignment range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DynamicPayloadType(u8);

impl DynamicPayloadType {
    /// Parses a payload type in the inclusive dynamic range 96 through 127.
    pub const fn new(value: u8) -> Result<Self, PayloadTypeError> {
        if value < DYNAMIC_PAYLOAD_TYPE_START || value > DYNAMIC_PAYLOAD_TYPE_END {
            return Err(PayloadTypeError { value });
        }
        Ok(Self(value))
    }

    /// Returns the seven-bit payload type value.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.0
    }
}

/// A value outside the RTP dynamic payload type range.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
#[error("RTP payload type {value} is outside the dynamic range 96..=127")]
pub struct PayloadTypeError {
    value: u8,
}

impl PayloadTypeError {
    /// Returns the rejected payload type.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.value
    }
}

/// Header metadata retained from an authenticated ingress RTP packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngressRtpHeader {
    payload_type: u8,
    sequence_number: u64,
    timestamp: u64,
    ssrc: u32,
    marker: bool,
}

impl IngressRtpHeader {
    /// Creates authenticated RTP header metadata.
    #[must_use]
    pub const fn new(
        payload_type: u8,
        sequence_number: u64,
        timestamp: u64,
        ssrc: u32,
        marker: bool,
    ) -> Self {
        Self {
            payload_type,
            sequence_number,
            timestamp,
            ssrc,
            marker,
        }
    }
}

/// Authenticated RTP packet surfaced by an ingress peer.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct IngressPacket {
    /// Actual payload type observed on the authenticated RTP packet.
    pub payload_type: u8,
    /// RTP sequence number after rollover extension.
    pub sequence_number: u64,
    /// RTP timestamp after rollover extension.
    pub timestamp: u64,
    /// RTP synchronization source.
    pub ssrc: u32,
    /// RTP marker bit.
    pub marker: bool,
    /// Authenticated RTP payload without its header.
    pub payload: Arc<[u8]>,
    /// Monotonic arrival instant supplied with the network input.
    pub arrival: Instant,
}

impl IngressPacket {
    /// Creates an authenticated packet from its header, opaque payload, and arrival instant.
    #[must_use]
    pub const fn new(header: IngressRtpHeader, payload: Arc<[u8]>, arrival: Instant) -> Self {
        Self {
            payload_type: header.payload_type,
            sequence_number: header.sequence_number,
            timestamp: header.timestamp,
            ssrc: header.ssrc,
            marker: header.marker,
            payload,
            arrival,
        }
    }
}

/// An ingress packet accepted by the external reorder and drop policy.
#[derive(Debug, Clone)]
pub struct AcceptedIngressPacket {
    generation: Generation,
    packet: IngressPacket,
}

impl AcceptedIngressPacket {
    /// Marks an authenticated packet as accepted for one source generation.
    #[must_use]
    pub const fn new(generation: Generation, packet: IngressPacket) -> Self {
        Self { generation, packet }
    }

    /// Returns the source generation that owns this accepted packet.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Returns the authenticated ingress packet.
    #[must_use]
    pub const fn packet(&self) -> &IngressPacket {
        &self.packet
    }

    pub(super) fn into_parts(self) -> (Generation, IngressPacket) {
        (self.generation, self.packet)
    }
}

/// Application-owned RTP fields ready for one negotiated egress stream.
#[derive(Debug, Clone)]
pub struct MappedPacket {
    pub(super) payload_type: DynamicPayloadType,
    pub(super) sequence_number: SeqNo,
    pub(super) timestamp: u32,
    pub(super) ssrc: Ssrc,
    pub(super) marker: bool,
    pub(super) payload: Arc<[u8]>,
    pub(super) wallclock: Instant,
}

impl MappedPacket {
    /// Returns the negotiated downstream payload type.
    #[must_use]
    pub const fn payload_type(&self) -> DynamicPayloadType {
        self.payload_type
    }

    /// Returns the application-owned extended sequence number.
    #[must_use]
    pub const fn sequence_number(&self) -> SeqNo {
        self.sequence_number
    }

    /// Returns the mapped 90 kHz timestamp modulo 2^32.
    #[must_use]
    pub const fn timestamp(&self) -> u32 {
        self.timestamp
    }

    /// Returns the SDP-created egress synchronization source.
    #[must_use]
    pub const fn ssrc(&self) -> Ssrc {
        self.ssrc
    }

    /// Returns the original RTP marker bit.
    #[must_use]
    pub const fn marker(&self) -> bool {
        self.marker
    }

    /// Returns the original opaque RTP payload allocation.
    #[must_use]
    pub const fn payload(&self) -> &Arc<[u8]> {
        &self.payload
    }

    /// Returns the nondecreasing rebased arrival wallclock.
    #[must_use]
    pub const fn wallclock(&self) -> Instant {
        self.wallclock
    }
}
