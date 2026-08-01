use std::sync::Arc;
use std::time::Instant;

use r2rtc::limits::Generation;
use r2rtc::media::{IngressPacket, IngressRtpHeader, MediaQueue, ReorderOutput, RtpReorderBuffer};
use r2rtc::metrics::Metrics;

use super::rtp_fixture::RtpPacketFixture;

pub(crate) const GENERATION: Generation = Generation::new(15);
pub(crate) const SSRC: u32 = 0x1111_1111;

pub(crate) const fn header(sequence: u64, timestamp: u64, marker: bool) -> IngressRtpHeader {
    IngressRtpHeader::new(96, sequence, timestamp, SSRC, marker)
}

pub(crate) fn packet(header: IngressRtpHeader, payload: &[u8], arrival: Instant) -> IngressPacket {
    IngressPacket::new(header, Arc::from(payload), arrival)
}

pub(crate) fn fixture_packet(
    source: &RtpPacketFixture,
    sequence: u64,
    arrival: Instant,
) -> IngressPacket {
    IngressPacket::new(
        IngressRtpHeader::new(
            source.payload_type().value(),
            sequence,
            u64::from(source.timestamp()),
            source.ssrc(),
            source.marker().value(),
        ),
        Arc::from(source.payload()),
        arrival,
    )
}

pub(crate) fn enqueue_batch(
    queue: &mut MediaQueue<'_>,
    batch: Vec<ReorderOutput>,
) -> Result<Vec<r2rtc::media::QueueOutcome>, Box<dyn std::error::Error>> {
    batch
        .into_iter()
        .map(|output| queue.enqueue(output).map_err(Into::into))
        .collect()
}

pub(crate) fn push_packet(
    reorder: &mut RtpReorderBuffer<'_>,
    queue: &mut MediaQueue<'_>,
    packet: IngressPacket,
) -> Result<Vec<r2rtc::media::QueueOutcome>, Box<dyn std::error::Error>> {
    enqueue_batch(queue, reorder.push(GENERATION, packet)?.into_packets())
}

pub(crate) const fn owners(metrics: &Metrics) -> (RtpReorderBuffer<'_>, MediaQueue<'_>) {
    (
        RtpReorderBuffer::new(GENERATION, metrics),
        MediaQueue::new(GENERATION, metrics),
    )
}

pub(crate) fn fu_payload(header: u8, len: usize) -> Vec<u8> {
    let mut payload = vec![0x7c, header];
    payload.resize(len.max(2), 0);
    payload
}
