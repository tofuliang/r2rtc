use std::collections::VecDeque;

use thiserror::Error;

use crate::limits::{Bytes, DropCount, Generation, PacketCount, TimestampCount};
use crate::metrics::{CounterError, GaugeError, Metrics};

use super::feedback::FeedbackEvent;
use super::h264::classify;
use super::packet::AcceptedIngressPacket;
use super::queue_accounting::{QueueDelta, add, remove};
use super::reorder::{PacketContinuity, ReorderOutput};

#[derive(Debug)]
pub(super) struct BuildingFrame {
    pub(super) timestamp: u64,
    pub(super) packets: Vec<AcceptedIngressPacket>,
    pub(super) bytes: u64,
    pub(super) idr: bool,
    pub(super) fu_open: bool,
}

#[derive(Debug)]
/// One complete H.264 access unit ready for downstream packet emission.
pub struct QueuedFrame {
    pub(super) timestamp: u64,
    pub(super) packets: Vec<AcceptedIngressPacket>,
    pub(super) bytes: u64,
    pub(super) idr: bool,
}

impl QueuedFrame {
    /// Returns the extended RTP timestamp shared by the frame packets.
    #[must_use]
    pub const fn timestamp(&self) -> u64 {
        self.timestamp
    }

    /// Returns all accepted packets as one indivisible downstream unit.
    #[must_use]
    pub fn packets(&self) -> &[AcceptedIngressPacket] {
        &self.packets
    }

    /// Returns whether the frame contains an IDR NAL unit.
    #[must_use]
    pub const fn is_idr(&self) -> bool {
        self.idr
    }

    pub(super) fn delta(&self) -> Result<QueueDelta, QueueError> {
        Ok(QueueDelta {
            packets: PacketCount::new(u64::try_from(self.packets.len())?),
            bytes: Bytes::new(self.bytes),
            timestamps: TimestampCount::new(1),
        })
    }
}

#[derive(Debug, Clone, Copy)]
/// Observable effects of one nonblocking queue insertion.
pub struct QueueOutcome {
    pub(super) dropped_frames: DropCount,
    pub(super) keyframe_request: Option<FeedbackEvent>,
    pub(super) recovered: bool,
}

impl QueueOutcome {
    pub(super) const fn new() -> Self {
        Self {
            dropped_frames: DropCount::new(0),
            keyframe_request: None,
            recovered: false,
        }
    }

    /// Returns the number of whole frames discarded by this insertion.
    #[must_use]
    pub const fn dropped_frames(self) -> DropCount {
        self.dropped_frames
    }

    /// Returns the semantic keyframe request produced by new continuity loss.
    #[must_use]
    pub const fn keyframe_request(self) -> Option<FeedbackEvent> {
        self.keyframe_request
    }

    /// Returns whether this insertion completed the first IDR after loss.
    #[must_use]
    pub const fn recovered(self) -> bool {
        self.recovered
    }
}

#[derive(Debug)]
/// Single-owner, frame-aware H.264 media queue with fixed resource ceilings.
pub struct MediaQueue<'a> {
    pub(super) generation: Generation,
    pub(super) metrics: &'a Metrics,
    pub(super) frames: VecDeque<QueuedFrame>,
    pub(super) building: Option<BuildingFrame>,
    pub(super) suppressed_timestamp: Option<u64>,
    pub(super) waiting_for_idr: bool,
    pub(super) local: QueueDelta,
}

impl<'a> MediaQueue<'a> {
    /// Creates an empty queue for one active source generation.
    #[must_use]
    pub const fn new(generation: Generation, metrics: &'a Metrics) -> Self {
        Self {
            generation,
            metrics,
            frames: VecDeque::new(),
            building: None,
            suppressed_timestamp: None,
            waiting_for_idr: false,
            local: QueueDelta {
                packets: PacketCount::new(0),
                bytes: Bytes::new(0),
                timestamps: TimestampCount::new(0),
            },
        }
    }

    /// Enqueues one reordered packet without awaiting downstream capacity.
    pub fn enqueue(&mut self, output: ReorderOutput) -> Result<QueueOutcome, QueueError> {
        let (generation, packet, continuity) = output.into_parts();
        self.require_generation(generation)?;
        let mut outcome = QueueOutcome::new();
        if self.suppressed_timestamp == Some(packet.timestamp) {
            return Ok(outcome);
        }
        self.suppressed_timestamp = None;
        if continuity == PacketContinuity::Gap {
            let same_frame = self
                .building
                .as_ref()
                .is_some_and(|frame| frame.timestamp == packet.timestamp);
            self.drop_building(&mut outcome)?;
            self.enter_recovery(&mut outcome)?;
            if same_frame {
                self.suppressed_timestamp = Some(packet.timestamp);
                return Ok(outcome);
            }
        }
        let Ok(fragment) = classify(&packet.payload) else {
            self.drop_affected_frame(packet.timestamp, &mut outcome)?;
            return Ok(outcome);
        };
        if self.timestamp_conflicts(packet.timestamp) {
            self.drop_affected_frame(packet.timestamp, &mut outcome)?;
            return Ok(outcome);
        }
        if self
            .building
            .as_ref()
            .is_some_and(|frame| frame.timestamp != packet.timestamp)
        {
            self.drop_building(&mut outcome)?;
            self.enter_recovery(&mut outcome)?;
        }
        if self.waiting_for_idr
            && self.building.is_none()
            && !fragment.starts_idr()
            && !fragment.can_prefix_idr()
        {
            self.record_unstored_drop(packet.timestamp, &mut outcome)?;
            return Ok(outcome);
        }
        self.make_room(&packet, fragment, &mut outcome)?;
        if self.suppressed_timestamp == Some(packet.timestamp) {
            return Ok(outcome);
        }
        if !self.fragment_is_valid(fragment, packet.marker) {
            self.drop_affected_frame(packet.timestamp, &mut outcome)?;
            return Ok(outcome);
        }
        self.store_packet(generation, packet, fragment)?;
        if self.building.as_ref().is_some_and(|frame| {
            frame
                .packets
                .last()
                .is_some_and(|item| item.packet().marker)
        }) {
            self.finish_frame(&mut outcome)?;
        }
        Ok(outcome)
    }

    /// Removes the oldest complete frame as an indivisible unit.
    pub fn pop_frame(&mut self) -> Result<Option<QueuedFrame>, QueueError> {
        let Some(frame) = self.frames.pop_front() else {
            return Ok(None);
        };
        self.account_remove(frame.delta()?)?;
        Ok(Some(frame))
    }

    /// Clears all media and advances ownership to a newer generation.
    pub fn reset_generation(&mut self, next: Generation) -> Result<(), QueueError> {
        if next <= self.generation {
            return Err(QueueError::GenerationNotAdvanced {
                active: self.generation,
                requested: next,
            });
        }
        self.cancel()?;
        self.generation = next;
        Ok(())
    }

    /// Releases all queued accounting without changing generation ownership.
    pub fn cancel(&mut self) -> Result<(), QueueError> {
        if let Some(building) = self.building.take() {
            self.account_remove(super::queue_policy::building_delta(&building)?)?;
        }
        while let Some(frame) = self.frames.pop_front() {
            self.account_remove(frame.delta()?)?;
        }
        self.suppressed_timestamp = None;
        self.waiting_for_idr = false;
        Ok(())
    }

    /// Returns whether non-IDR input is being suppressed after continuity loss.
    #[must_use]
    pub const fn waiting_for_idr(&self) -> bool {
        self.waiting_for_idr
    }

    pub(super) fn account_add(&mut self, delta: QueueDelta) -> Result<(), QueueError> {
        add(self.metrics, delta)?;
        self.local.add(delta);
        Ok(())
    }

    pub(super) fn account_remove(&mut self, delta: QueueDelta) -> Result<(), QueueError> {
        remove(self.metrics, delta)?;
        self.local.remove(delta);
        Ok(())
    }
}

impl Drop for MediaQueue<'_> {
    fn drop(&mut self) {
        let _result = self.cancel();
    }
}

#[derive(Debug, Error)]
#[non_exhaustive]
/// Typed queue ownership, accounting, and conversion failures.
pub enum QueueError {
    /// A packet belongs to a generation other than the active queue owner.
    #[error("media queue generation mismatch: active={active}, observed={observed}")]
    GenerationMismatch {
        /// Active generation.
        active: Generation,
        /// Rejected packet generation.
        observed: Generation,
    },
    /// A reset attempted to reuse or move behind the active generation.
    #[error("media queue generation did not advance: active={active}, requested={requested}")]
    GenerationNotAdvanced {
        /// Active generation.
        active: Generation,
        /// Rejected reset generation.
        requested: Generation,
    },
    /// The typed packet gauge could not be updated.
    #[error("media queue packet gauge failed")]
    PacketGauge(#[from] GaugeError<PacketCount>),
    /// The typed byte gauge could not be updated.
    #[error("media queue byte gauge failed")]
    ByteGauge(#[from] GaugeError<Bytes>),
    /// The typed timestamp gauge could not be updated.
    #[error("media queue timestamp gauge failed")]
    TimestampGauge(#[from] GaugeError<TimestampCount>),
    /// The typed frame-drop counter could not be updated.
    #[error("media queue drop counter failed")]
    DropCounter(#[from] CounterError<DropCount>),
    /// A platform collection length could not be represented as a typed count.
    #[error("media queue count conversion failed")]
    CountConversion(#[from] std::num::TryFromIntError),
}
