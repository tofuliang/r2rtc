use r2rtc::limits::{
    MEDIA_QUEUE_BYTE_LIMIT, MEDIA_QUEUE_PACKET_LIMIT, MEDIA_QUEUE_TIMESTAMP_LIMIT,
};
use r2rtc::metrics::Metrics;

#[derive(Debug, Default)]
pub(crate) struct QueueHighWater {
    packets: u64,
    bytes: u64,
    timestamps: u64,
    samples: u64,
}

impl QueueHighWater {
    pub(crate) fn observe(&mut self, metrics: &Metrics) {
        let snapshot = metrics.snapshot();
        self.packets = self.packets.max(snapshot.media_queue_packets.get());
        self.bytes = self.bytes.max(snapshot.media_queue_bytes.get());
        self.timestamps = self.timestamps.max(snapshot.media_queue_timestamps.get());
        self.samples = self.samples.saturating_add(1);
    }

    pub(crate) fn validate(&self) -> Result<(), std::io::Error> {
        let configured = (
            MEDIA_QUEUE_PACKET_LIMIT.get(),
            MEDIA_QUEUE_BYTE_LIMIT.get(),
            MEDIA_QUEUE_TIMESTAMP_LIMIT.get(),
        );
        let observed = (self.packets, self.bytes, self.timestamps);
        if self.samples == 0 || observed != configured {
            return Err(std::io::Error::other(format!(
                "queue high-water observation is absent or inconsistent: samples={}, observed={observed:?}, configured={configured:?}",
                self.samples
            )));
        }
        Ok(())
    }
}
