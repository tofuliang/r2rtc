use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::limits::{
    DropCount, Generation, PacketCount, REORDER_WINDOW_DELAY, REORDER_WINDOW_PACKET_LIMIT,
};
use crate::metrics::{CounterError, Metrics};

use super::packet::IngressPacket;

const REORDER_DELAY: Duration = Duration::from_millis(REORDER_WINDOW_DELAY.get());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
/// Continuity observed immediately before one reordered packet.
pub enum PacketContinuity {
    /// The packet follows the previously emitted sequence number.
    Contiguous,
    /// One or more source sequence numbers were declared lost.
    Gap,
}

#[derive(Debug, Clone)]
/// One generation-owned packet released from the bounded reorder window.
pub struct ReorderOutput {
    generation: Generation,
    packet: IngressPacket,
    continuity: PacketContinuity,
}

impl ReorderOutput {
    /// Returns the authenticated extended source sequence number.
    #[must_use]
    pub const fn sequence_number(&self) -> u64 {
        self.packet.sequence_number
    }

    /// Returns continuity immediately before this packet.
    #[must_use]
    pub const fn continuity(&self) -> PacketContinuity {
        self.continuity
    }

    pub(super) fn into_parts(self) -> (Generation, IngressPacket, PacketContinuity) {
        (self.generation, self.packet, self.continuity)
    }
}

#[derive(Debug, Default)]
/// A bounded group of packets released by one reorder operation.
pub struct ReorderBatch(Vec<ReorderOutput>);

impl ReorderBatch {
    /// Returns whether the operation released no packets.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns released packets in source sequence order.
    #[must_use]
    pub fn packets(&self) -> &[ReorderOutput] {
        &self.0
    }

    /// Returns released source sequence numbers in output order.
    #[must_use]
    pub fn sequences(&self) -> Vec<u64> {
        self.0.iter().map(ReorderOutput::sequence_number).collect()
    }

    /// Transfers all released packets to the frame-aware queue owner.
    #[must_use]
    pub fn into_packets(self) -> Vec<ReorderOutput> {
        self.0
    }
}

#[derive(Debug)]
/// Single-owner RTP reorder window bounded by packet count and arrival delay.
pub struct RtpReorderBuffer<'a> {
    generation: Generation,
    metrics: &'a Metrics,
    next_sequence: Option<u64>,
    buffered: BTreeMap<u64, IngressPacket>,
    gap_started_at: Option<Instant>,
}

impl<'a> RtpReorderBuffer<'a> {
    /// Creates an empty reorder owner for one active generation.
    #[must_use]
    pub const fn new(generation: Generation, metrics: &'a Metrics) -> Self {
        Self {
            generation,
            metrics,
            next_sequence: None,
            buffered: BTreeMap::new(),
            gap_started_at: None,
        }
    }

    /// Accepts one authenticated packet without waiting for downstream work.
    pub fn push(
        &mut self,
        generation: Generation,
        packet: IngressPacket,
    ) -> Result<ReorderBatch, ReorderError> {
        self.require_generation(generation)?;
        let Some(expected) = self.next_sequence else {
            self.next_sequence = Some(packet.sequence_number.wrapping_add(1));
            return Ok(ReorderBatch(vec![ReorderOutput {
                generation,
                packet,
                continuity: PacketContinuity::Contiguous,
            }]));
        };
        if packet.sequence_number < expected || self.buffered.contains_key(&packet.sequence_number)
        {
            self.record_drop()?;
            return Ok(ReorderBatch::default());
        }
        if packet.sequence_number == expected {
            let mut output = vec![self.output(packet, PacketContinuity::Contiguous)];
            self.drain_contiguous(&mut output, PacketContinuity::Contiguous);
            return Ok(ReorderBatch(output));
        }
        let arrival = packet.arrival;
        if self.buffered_packets() == REORDER_WINDOW_PACKET_LIMIT {
            let mut output = self.release_gap()?;
            self.accept_after_release(packet, &mut output)?;
            return Ok(ReorderBatch(output));
        }
        self.buffered.insert(packet.sequence_number, packet);
        self.gap_started_at.get_or_insert(arrival);
        if self.gap_is_due(arrival) {
            return self.release_gap().map(ReorderBatch);
        }
        Ok(ReorderBatch::default())
    }

    /// Releases a pending gap when the 50 ms arrival budget has elapsed.
    pub fn flush_due(&mut self, now: Instant) -> Result<ReorderBatch, ReorderError> {
        if self.gap_is_due(now) {
            return self.release_gap().map(ReorderBatch);
        }
        Ok(ReorderBatch::default())
    }

    /// Clears old packets and advances ownership to a newer generation.
    pub fn reset_generation(&mut self, next: Generation) -> Result<(), ReorderError> {
        if next <= self.generation {
            return Err(ReorderError::GenerationNotAdvanced {
                active: self.generation,
                requested: next,
            });
        }
        self.generation = next;
        self.clear();
        Ok(())
    }

    /// Clears all buffered packets without changing generation ownership.
    pub fn cancel(&mut self) -> Result<(), ReorderError> {
        self.clear();
        Ok(())
    }

    /// Returns the current number of retained future packets.
    #[must_use]
    pub fn buffered_packets(&self) -> PacketCount {
        PacketCount::new(u64::try_from(self.buffered.len()).unwrap_or(u64::MAX))
    }

    fn require_generation(&self, observed: Generation) -> Result<(), ReorderError> {
        if observed != self.generation {
            return Err(ReorderError::GenerationMismatch {
                active: self.generation,
                observed,
            });
        }
        Ok(())
    }

    fn accept_after_release(
        &mut self,
        packet: IngressPacket,
        output: &mut Vec<ReorderOutput>,
    ) -> Result<(), ReorderError> {
        let expected = self
            .next_sequence
            .ok_or(ReorderError::MissingSequenceState)?;
        match packet.sequence_number.cmp(&expected) {
            Ordering::Equal => {
                output.push(self.output(packet, PacketContinuity::Contiguous));
                self.drain_contiguous(output, PacketContinuity::Contiguous);
            }
            Ordering::Greater => {
                self.gap_started_at = Some(packet.arrival);
                self.buffered.insert(packet.sequence_number, packet);
            }
            Ordering::Less => self.record_drop()?,
        }
        Ok(())
    }

    fn release_gap(&mut self) -> Result<Vec<ReorderOutput>, ReorderError> {
        let sequence = self
            .buffered
            .first_key_value()
            .map(|(sequence, _)| *sequence)
            .ok_or(ReorderError::MissingSequenceState)?;
        let packet = self
            .buffered
            .remove(&sequence)
            .ok_or(ReorderError::MissingSequenceState)?;
        self.next_sequence = Some(sequence);
        self.record_drop()?;
        let mut output = vec![self.output(packet, PacketContinuity::Gap)];
        self.drain_contiguous(&mut output, PacketContinuity::Contiguous);
        Ok(output)
    }

    fn drain_contiguous(&mut self, output: &mut Vec<ReorderOutput>, continuity: PacketContinuity) {
        while let Some(expected) = self.next_sequence {
            let Some(packet) = self.buffered.remove(&expected) else {
                break;
            };
            output.push(self.output(packet, continuity));
        }
        self.gap_started_at = self
            .buffered
            .first_key_value()
            .map(|(_, packet)| packet.arrival);
    }

    const fn output(
        &mut self,
        packet: IngressPacket,
        continuity: PacketContinuity,
    ) -> ReorderOutput {
        self.next_sequence = Some(packet.sequence_number.wrapping_add(1));
        ReorderOutput {
            generation: self.generation,
            packet,
            continuity,
        }
    }

    fn gap_is_due(&self, now: Instant) -> bool {
        self.gap_started_at.is_some_and(|started| {
            now.checked_duration_since(started)
                .is_some_and(|elapsed| elapsed >= REORDER_DELAY)
        })
    }

    fn record_drop(&self) -> Result<(), ReorderError> {
        self.metrics.reorder_drops.increment(DropCount::new(1))?;
        Ok(())
    }

    fn clear(&mut self) {
        self.next_sequence = None;
        self.buffered.clear();
        self.gap_started_at = None;
    }
}

#[derive(Debug, Error)]
#[non_exhaustive]
/// Typed failures from generation ownership, metrics, or internal ordering state.
pub enum ReorderError {
    /// A packet belongs to a generation other than the active owner.
    #[error("reorder generation mismatch: active={active}, observed={observed}")]
    GenerationMismatch {
        /// Active generation.
        active: Generation,
        /// Rejected packet generation.
        observed: Generation,
    },
    /// A reset attempted to reuse or move behind the active generation.
    #[error("reorder generation did not advance: active={active}, requested={requested}")]
    GenerationNotAdvanced {
        /// Active generation.
        active: Generation,
        /// Rejected reset generation.
        requested: Generation,
    },
    /// The typed reorder-drop counter could not be updated.
    #[error("reorder drop counter failed")]
    DropCounter(#[from] CounterError<DropCount>),
    /// A logically required sequence cursor or buffered packet was absent.
    #[error("reorder sequence state is unavailable")]
    MissingSequenceState,
}
