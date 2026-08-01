use std::time::Instant;

use str0m::rtp::{SeqNo, Ssrc};
use thiserror::Error;

use crate::limits::Generation;

use super::packet::{AcceptedIngressPacket, DynamicPayloadType, MappedPacket};

/// Caller-supplied random coordinates and clock origin for one egress generation.
#[derive(Debug, Clone, Copy)]
pub struct GenerationSeed {
    sequence_base: u16,
    timestamp_offset: u32,
    wallclock_origin: Instant,
}

impl GenerationSeed {
    /// Creates an explicit seed without consulting global randomness or a global clock.
    #[must_use]
    pub const fn new(sequence_base: u16, timestamp_offset: u32, wallclock_origin: Instant) -> Self {
        Self {
            sequence_base,
            timestamp_offset,
            wallclock_origin,
        }
    }
}

/// Source and SDP-created egress identity for one mapping generation.
#[derive(Debug, Clone, Copy)]
pub struct GenerationConfig {
    source_generation: Generation,
    egress_ssrc: Ssrc,
    seed: GenerationSeed,
}

impl GenerationConfig {
    /// Creates a generation from caller-owned identity, entropy, and clock values.
    #[must_use]
    pub const fn new(
        source_generation: Generation,
        egress_ssrc: Ssrc,
        seed: GenerationSeed,
    ) -> Self {
        Self {
            source_generation,
            egress_ssrc,
            seed,
        }
    }
}

#[derive(Debug)]
struct ActiveGeneration {
    source_generation: Generation,
    egress_ssrc: Ssrc,
    next_sequence: u64,
    timestamp_offset: u32,
    wallclock_origin: Instant,
    ingress_payload_type: Option<DynamicPayloadType>,
    ingress_ssrc: Option<u32>,
    timestamp_origin: Option<u32>,
    arrival_origin: Option<Instant>,
    last_wallclock: Option<Instant>,
}

impl ActiveGeneration {
    fn new(config: GenerationConfig) -> Self {
        Self {
            source_generation: config.source_generation,
            egress_ssrc: config.egress_ssrc,
            next_sequence: u64::from(config.seed.sequence_base),
            timestamp_offset: config.seed.timestamp_offset,
            wallclock_origin: config.seed.wallclock_origin,
            ingress_payload_type: None,
            ingress_ssrc: None,
            timestamp_origin: None,
            arrival_origin: None,
            last_wallclock: None,
        }
    }
}

/// Stateful mapper for one downstream RTP payload and one active egress generation.
#[derive(Debug)]
pub struct RtpGenerationMapper {
    downstream_payload_type: DynamicPayloadType,
    generation: ActiveGeneration,
}

impl RtpGenerationMapper {
    /// Creates a mapper from a negotiated downstream PT and explicit generation seed.
    #[must_use]
    pub fn new(downstream_payload_type: DynamicPayloadType, generation: GenerationConfig) -> Self {
        Self {
            downstream_payload_type,
            generation: ActiveGeneration::new(generation),
        }
    }

    /// Clears all PT, sequence, timestamp, source, and wallclock state for a newer generation.
    pub fn reset_generation(&mut self, generation: GenerationConfig) -> Result<(), MapperError> {
        let active = self.generation.source_generation;
        if active.get() == u64::MAX {
            return Err(MapperError::GenerationExhausted { active });
        }
        if generation.source_generation <= active {
            return Err(MapperError::GenerationNotAdvanced {
                active,
                requested: generation.source_generation,
            });
        }
        self.generation = ActiveGeneration::new(generation);
        Ok(())
    }

    /// Returns the first dynamic ingress PT bound in the active generation.
    #[must_use]
    pub const fn bound_ingress_payload_type(&self) -> Option<DynamicPayloadType> {
        self.generation.ingress_payload_type
    }

    /// Maps one packet only after the caller has accepted its reorder/drop disposition.
    pub fn map_accepted(
        &mut self,
        accepted: AcceptedIngressPacket,
    ) -> Result<MappedPacket, MapperError> {
        let (source_generation, packet) = accepted.into_parts();
        if source_generation != self.generation.source_generation {
            return Err(MapperError::GenerationMismatch {
                expected: self.generation.source_generation,
                observed: source_generation,
            });
        }
        let ingress_payload_type = DynamicPayloadType::new(packet.payload_type).map_err(|_| {
            MapperError::InvalidIngressPayloadType {
                observed: packet.payload_type,
            }
        })?;
        if let Some(bound) = self.generation.ingress_payload_type
            && bound != ingress_payload_type
        {
            return Err(MapperError::ConflictingPayloadType {
                bound: bound.value(),
                observed: ingress_payload_type.value(),
            });
        }
        if let Some(bound) = self.generation.ingress_ssrc
            && bound != packet.ssrc
        {
            return Err(MapperError::ConflictingSourceSsrc {
                bound,
                observed: packet.ssrc,
            });
        }

        let [byte0, byte1, byte2, byte3, _, _, _, _] = packet.timestamp.to_le_bytes();
        let source_timestamp = u32::from_le_bytes([byte0, byte1, byte2, byte3]);
        let timestamp_origin = self.generation.timestamp_origin.unwrap_or(source_timestamp);
        let timestamp = self
            .generation
            .timestamp_offset
            .wrapping_add(source_timestamp.wrapping_sub(timestamp_origin));
        let arrival_origin = self.generation.arrival_origin.unwrap_or(packet.arrival);
        let arrival_delta = packet
            .arrival
            .checked_duration_since(arrival_origin)
            .unwrap_or_default();
        let rebased_wallclock = self
            .generation
            .wallclock_origin
            .checked_add(arrival_delta)
            .ok_or(MapperError::WallclockOverflow)?;
        let wallclock = self
            .generation
            .last_wallclock
            .map_or(rebased_wallclock, |last| last.max(rebased_wallclock));
        let sequence_number = SeqNo::from(self.generation.next_sequence);

        self.generation.ingress_payload_type = Some(ingress_payload_type);
        self.generation.ingress_ssrc = Some(packet.ssrc);
        self.generation.timestamp_origin = Some(timestamp_origin);
        self.generation.arrival_origin = Some(arrival_origin);
        self.generation.last_wallclock = Some(wallclock);
        self.generation.next_sequence = self.generation.next_sequence.wrapping_add(1);

        Ok(MappedPacket {
            payload_type: self.downstream_payload_type,
            sequence_number,
            timestamp,
            ssrc: self.generation.egress_ssrc,
            marker: packet.marker,
            payload: packet.payload,
            wallclock,
        })
    }
}

/// Typed failures that terminate or defer one mapping generation.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum MapperError {
    /// The authenticated packet did not carry a dynamic PT.
    #[error("ingress RTP payload type {observed} is not dynamic")]
    InvalidIngressPayloadType {
        /// Rejected observed payload type.
        observed: u8,
    },
    /// The generation already bound a different dynamic ingress PT.
    #[error("ingress RTP payload type changed from {bound} to {observed}")]
    ConflictingPayloadType {
        /// First bound payload type.
        bound: u8,
        /// Conflicting observed payload type.
        observed: u8,
    },
    /// The packet belongs to a source generation that is not active.
    #[error("packet generation {observed} does not match active generation {expected}")]
    GenerationMismatch {
        /// Active source generation.
        expected: Generation,
        /// Packet source generation.
        observed: Generation,
    },
    /// A reset attempted to reuse or move backward from the active generation.
    #[error("requested generation {requested} does not advance active generation {active}")]
    GenerationNotAdvanced {
        /// Active source generation.
        active: Generation,
        /// Reused or older requested generation.
        requested: Generation,
    },
    /// The active generation has no representable successor.
    #[error("active generation {active} is exhausted")]
    GenerationExhausted {
        /// Maximum active source generation.
        active: Generation,
    },
    /// One source generation attempted to mix synchronization sources.
    #[error("ingress SSRC changed from {bound} to {observed} without a generation reset")]
    ConflictingSourceSsrc {
        /// First bound ingress SSRC.
        bound: u32,
        /// Conflicting ingress SSRC.
        observed: u32,
    },
    /// Rebasing the arrival duration exceeded the platform instant range.
    #[error("rebased RTP wallclock exceeds the platform instant range")]
    WallclockOverflow,
}
