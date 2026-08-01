#![forbid(unsafe_code)]
#![doc = "Cancellation-safe media queue accounting regression."]

use std::sync::Arc;
use std::time::Instant;

use r2rtc::limits::Generation;
use r2rtc::media::{IngressPacket, IngressRtpHeader, MediaQueue, RtpReorderBuffer};
use r2rtc::metrics::Metrics;

#[test]
fn dropping_owner_releases_queued_packet_accounting() -> Result<(), Box<dyn std::error::Error>> {
    // Given: one complete IDR packet is accounted by a queue owned by a cancellable pipeline.
    let metrics = Metrics::new();
    let generation = Generation::new(20);
    let mut reorder = RtpReorderBuffer::new(generation, &metrics);
    let mut queue = MediaQueue::new(generation, &metrics);
    let packet = IngressPacket::new(
        IngressRtpHeader::new(125, 1, 90_000, 0x2020_2020, true),
        Arc::from([0x65, 0x88, 0x84, 0x21]),
        Instant::now(),
    );
    for output in reorder.push(generation, packet)?.into_packets() {
        queue.enqueue(output)?;
    }
    assert_eq!(metrics.snapshot().media_queue_packets.get(), 1);

    // When: cancellation drops the queue owner without popping or explicitly cancelling it.
    drop(queue);

    // Then: RAII releases every queue gauge back to its initial baseline.
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.media_queue_packets.get(), 0);
    assert_eq!(snapshot.media_queue_bytes.get(), 0);
    assert_eq!(snapshot.media_queue_timestamps.get(), 0);
    Ok(())
}
