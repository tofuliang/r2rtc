use crate::limits::{
    Bytes, DropCount, Generation, MEDIA_QUEUE_BYTE_LIMIT, MEDIA_QUEUE_PACKET_LIMIT,
    MEDIA_QUEUE_TIMESTAMP_LIMIT, PacketCount, TimestampCount,
};

use super::feedback::{FeedbackEvent, FeedbackTrigger};
use super::h264::H264Fragment;
use super::packet::{AcceptedIngressPacket, IngressPacket};
use super::queue::{BuildingFrame, MediaQueue, QueueError, QueueOutcome, QueuedFrame};
use super::queue_accounting::QueueDelta;

impl MediaQueue<'_> {
    pub(super) fn require_generation(&self, observed: Generation) -> Result<(), QueueError> {
        if observed != self.generation {
            return Err(QueueError::GenerationMismatch {
                active: self.generation,
                observed,
            });
        }
        Ok(())
    }

    pub(super) fn timestamp_conflicts(&self, timestamp: u64) -> bool {
        self.frames.iter().any(|frame| frame.timestamp == timestamp)
    }

    pub(super) fn make_room(
        &mut self,
        packet: &IngressPacket,
        fragment: H264Fragment,
        outcome: &mut QueueOutcome,
    ) -> Result<(), QueueError> {
        let bytes = u64::try_from(packet.payload.len())?;
        if bytes > MEDIA_QUEUE_BYTE_LIMIT.get() {
            self.drop_affected_frame(packet.timestamp, outcome)?;
            return Ok(());
        }
        while self.would_exceed(bytes, packet.timestamp) {
            let Some(frame) = self.frames.pop_front() else {
                self.drop_affected_frame(packet.timestamp, outcome)?;
                return Ok(());
            };
            self.account_remove(frame.delta()?)?;
            self.record_drop(outcome)?;
            self.enter_recovery(outcome)?;
        }
        let can_build_recovery =
            self.building.is_some() || fragment.starts_idr() || fragment.can_prefix_idr();
        if self.waiting_for_idr && !can_build_recovery {
            self.drop_affected_frame(packet.timestamp, outcome)?;
        }
        Ok(())
    }

    fn would_exceed(&self, bytes: u64, timestamp: u64) -> bool {
        let new_timestamp = self
            .building
            .as_ref()
            .is_none_or(|frame| frame.timestamp != timestamp);
        self.local.packets.get() >= MEDIA_QUEUE_PACKET_LIMIT.get()
            || self.local.bytes.get().saturating_add(bytes) > MEDIA_QUEUE_BYTE_LIMIT.get()
            || (new_timestamp && self.local.timestamps.get() >= MEDIA_QUEUE_TIMESTAMP_LIMIT.get())
    }

    pub(super) fn fragment_is_valid(&self, fragment: H264Fragment, marker: bool) -> bool {
        let fu_open = self.building.as_ref().is_some_and(|frame| frame.fu_open);
        match (fu_open, fragment) {
            (true, H264Fragment::FuMiddle) | (false, H264Fragment::FuStart { .. }) => !marker,
            (true, H264Fragment::FuEnd) | (false, H264Fragment::Independent { .. }) => true,
            (true, H264Fragment::Independent { .. } | H264Fragment::FuStart { .. })
            | (false, H264Fragment::FuMiddle | H264Fragment::FuEnd) => false,
        }
    }

    pub(super) fn store_packet(
        &mut self,
        generation: Generation,
        packet: IngressPacket,
        fragment: H264Fragment,
    ) -> Result<(), QueueError> {
        let bytes = u64::try_from(packet.payload.len())?;
        let new_timestamp = self.building.is_none();
        self.account_add(QueueDelta {
            packets: PacketCount::new(1),
            bytes: Bytes::new(bytes),
            timestamps: TimestampCount::new(u64::from(new_timestamp)),
        })?;
        let frame = self.building.get_or_insert_with(|| BuildingFrame {
            timestamp: packet.timestamp,
            packets: Vec::new(),
            bytes: 0,
            idr: false,
            fu_open: false,
        });
        frame.bytes = frame.bytes.saturating_add(bytes);
        frame.idr |= fragment.starts_idr();
        frame.fu_open = match fragment {
            H264Fragment::FuStart { .. } => true,
            H264Fragment::FuEnd => false,
            H264Fragment::Independent { .. } | H264Fragment::FuMiddle => frame.fu_open,
        };
        frame
            .packets
            .push(AcceptedIngressPacket::new(generation, packet));
        Ok(())
    }

    pub(super) fn finish_frame(&mut self, outcome: &mut QueueOutcome) -> Result<(), QueueError> {
        let Some(frame) = self.building.take() else {
            return Ok(());
        };
        if frame.fu_open {
            self.account_remove(building_delta(&frame)?)?;
            self.record_drop(outcome)?;
            self.enter_recovery(outcome)?;
            self.suppressed_timestamp = Some(frame.timestamp);
            return Ok(());
        }
        if self.waiting_for_idr && !frame.idr {
            self.account_remove(building_delta(&frame)?)?;
            self.record_drop(outcome)?;
            return Ok(());
        }
        if frame.idr && self.waiting_for_idr {
            self.waiting_for_idr = false;
            outcome.recovered = true;
        }
        self.frames.push_back(QueuedFrame {
            timestamp: frame.timestamp,
            packets: frame.packets,
            bytes: frame.bytes,
            idr: frame.idr,
        });
        Ok(())
    }

    pub(super) fn drop_affected_frame(
        &mut self,
        timestamp: u64,
        outcome: &mut QueueOutcome,
    ) -> Result<(), QueueError> {
        if self.building.is_some() {
            self.drop_building(outcome)?;
        } else {
            self.record_drop(outcome)?;
        }
        self.enter_recovery(outcome)?;
        self.suppressed_timestamp = Some(timestamp);
        Ok(())
    }

    pub(super) fn drop_building(&mut self, outcome: &mut QueueOutcome) -> Result<(), QueueError> {
        if let Some(frame) = self.building.take() {
            self.account_remove(building_delta(&frame)?)?;
            self.record_drop(outcome)?;
        }
        Ok(())
    }

    pub(super) fn record_unstored_drop(
        &mut self,
        timestamp: u64,
        outcome: &mut QueueOutcome,
    ) -> Result<(), QueueError> {
        self.record_drop(outcome)?;
        self.suppressed_timestamp = Some(timestamp);
        Ok(())
    }

    fn record_drop(&self, outcome: &mut QueueOutcome) -> Result<(), QueueError> {
        self.metrics.queue_drops.increment(DropCount::new(1))?;
        outcome.dropped_frames = DropCount::new(outcome.dropped_frames.get().saturating_add(1));
        Ok(())
    }

    pub(super) fn enter_recovery(&mut self, outcome: &mut QueueOutcome) -> Result<(), QueueError> {
        if self.waiting_for_idr {
            return Ok(());
        }
        let mut dropped_frames = 0_u64;
        let mut dropped = QueueDelta {
            packets: PacketCount::new(0),
            bytes: Bytes::new(0),
            timestamps: TimestampCount::new(0),
        };
        for frame in self.frames.iter().filter(|frame| !frame.idr) {
            let delta = frame.delta()?;
            dropped.packets =
                PacketCount::new(dropped.packets.get().saturating_add(delta.packets.get()));
            dropped.bytes = Bytes::new(dropped.bytes.get().saturating_add(delta.bytes.get()));
            dropped.timestamps = TimestampCount::new(
                dropped
                    .timestamps
                    .get()
                    .saturating_add(delta.timestamps.get()),
            );
            dropped_frames = dropped_frames.saturating_add(1);
        }
        if dropped_frames != 0 {
            self.account_remove(dropped)?;
            if let Err(error) = self
                .metrics
                .queue_drops
                .increment(DropCount::new(dropped_frames))
            {
                self.account_add(dropped)?;
                return Err(QueueError::DropCounter(error));
            }
            self.frames.retain(|frame| frame.idr);
            outcome.dropped_frames =
                DropCount::new(outcome.dropped_frames.get().saturating_add(dropped_frames));
        }
        self.waiting_for_idr = true;
        outcome.keyframe_request = Some(FeedbackEvent::new(
            self.generation,
            FeedbackTrigger::MediaQueueLoss,
        ));
        Ok(())
    }
}

pub(super) fn building_delta(frame: &BuildingFrame) -> Result<QueueDelta, QueueError> {
    Ok(QueueDelta {
        packets: PacketCount::new(u64::try_from(frame.packets.len())?),
        bytes: Bytes::new(frame.bytes),
        timestamps: TimestampCount::new(1),
    })
}
