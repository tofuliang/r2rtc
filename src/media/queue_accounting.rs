use crate::limits::{Bytes, PacketCount, TimestampCount};
use crate::metrics::Metrics;

use super::queue::QueueError;

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct QueueDelta {
    pub(super) packets: PacketCount,
    pub(super) bytes: Bytes,
    pub(super) timestamps: TimestampCount,
}

impl QueueDelta {
    pub(super) const fn add(&mut self, delta: Self) {
        self.packets = PacketCount::new(self.packets.get().saturating_add(delta.packets.get()));
        self.bytes = Bytes::new(self.bytes.get().saturating_add(delta.bytes.get()));
        self.timestamps =
            TimestampCount::new(self.timestamps.get().saturating_add(delta.timestamps.get()));
    }

    pub(super) const fn remove(&mut self, delta: Self) {
        self.packets = PacketCount::new(self.packets.get().saturating_sub(delta.packets.get()));
        self.bytes = Bytes::new(self.bytes.get().saturating_sub(delta.bytes.get()));
        self.timestamps =
            TimestampCount::new(self.timestamps.get().saturating_sub(delta.timestamps.get()));
    }
}

pub(super) fn add(metrics: &Metrics, delta: QueueDelta) -> Result<(), QueueError> {
    metrics.media_queue_packets.try_increment(delta.packets)?;
    if let Err(error) = metrics.media_queue_bytes.try_increment(delta.bytes) {
        metrics.media_queue_packets.try_decrement(delta.packets)?;
        return Err(QueueError::ByteGauge(error));
    }
    if let Err(error) = metrics
        .media_queue_timestamps
        .try_increment(delta.timestamps)
    {
        metrics.media_queue_bytes.try_decrement(delta.bytes)?;
        metrics.media_queue_packets.try_decrement(delta.packets)?;
        return Err(QueueError::TimestampGauge(error));
    }
    Ok(())
}

pub(super) fn remove(metrics: &Metrics, delta: QueueDelta) -> Result<(), QueueError> {
    metrics
        .media_queue_timestamps
        .try_decrement(delta.timestamps)?;
    if let Err(error) = metrics.media_queue_bytes.try_decrement(delta.bytes) {
        metrics
            .media_queue_timestamps
            .try_increment(delta.timestamps)?;
        return Err(QueueError::ByteGauge(error));
    }
    if let Err(error) = metrics.media_queue_packets.try_decrement(delta.packets) {
        metrics.media_queue_bytes.try_increment(delta.bytes)?;
        metrics
            .media_queue_timestamps
            .try_increment(delta.timestamps)?;
        return Err(QueueError::PacketGauge(error));
    }
    Ok(())
}
