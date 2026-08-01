use std::sync::Arc;
use std::time::Instant;

use r2rtc::limits::{
    MEDIA_QUEUE_BYTE_LIMIT, MEDIA_QUEUE_PACKET_LIMIT, MEDIA_QUEUE_TIMESTAMP_LIMIT,
};
use r2rtc::metrics::Metrics;

use super::media_queue_fixture::{fu_payload, header, owners, packet, push_packet};

#[test]
fn ingress_packet_clone_shares_payload_storage() {
    // Given: one authenticated ingress packet with Arc-owned payload storage.
    let packet = packet(header(1, 1, true), &[0x65, 0x01], Instant::now());

    // When: fanout clones the packet control block.
    let cloned = packet.clone();

    // Then: both packets point at the same payload allocation.
    assert!(Arc::ptr_eq(&packet.payload, &cloned.payload));
}

#[test]
fn queue_packet_limit_drops_one_incomplete_frame_without_growth()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: one IDR FU-A frame occupies exactly 256 packets and remains incomplete.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(1, 10, false), &fu_payload(0x85, 3), now),
    )?;
    for sequence in 2..=MEDIA_QUEUE_PACKET_LIMIT.get() {
        push_packet(
            &mut reorder,
            &mut queue,
            packet(header(sequence, 10, false), &fu_payload(0x05, 3), now),
        )?;
    }
    assert_eq!(
        metrics.snapshot().media_queue_packets,
        MEDIA_QUEUE_PACKET_LIMIT
    );

    // When: the fragment that would become packet 257 arrives.
    let outcome = push_packet(
        &mut reorder,
        &mut queue,
        packet(header(257, 10, true), &fu_payload(0x45, 3), now),
    )?;

    // Then: the whole incomplete frame is dropped and no packet tail is retained.
    assert!(outcome.iter().any(|item| item.keyframe_request().is_some()));
    assert_eq!(metrics.snapshot().media_queue_packets.get(), 0);
    assert_eq!(metrics.snapshot().media_queue_bytes.get(), 0);
    assert_eq!(metrics.snapshot().media_queue_timestamps.get(), 0);
    assert_eq!(metrics.snapshot().queue_drops.get(), 1);
    Ok(())
}

#[test]
fn queue_packet_limit_is_local_while_metrics_are_aggregate()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: two independent viewers each fill their own 256-packet queue.
    let metrics = Metrics::new();
    let (mut first_reorder, mut first_queue) = owners(&metrics);
    let (mut second_reorder, mut second_queue) = owners(&metrics);
    let now = Instant::now();
    for sequence in 1..=MEDIA_QUEUE_PACKET_LIMIT.get() {
        let fragment = if sequence == 1 { 0x85 } else { 0x05 };
        push_packet(
            &mut first_reorder,
            &mut first_queue,
            packet(header(sequence, 10, false), &fu_payload(fragment, 3), now),
        )?;
        push_packet(
            &mut second_reorder,
            &mut second_queue,
            packet(header(sequence, 20, false), &fu_payload(fragment, 3), now),
        )?;
    }
    assert_eq!(metrics.snapshot().media_queue_packets.get(), 512);

    // When: only the first viewer exceeds its local packet budget.
    push_packet(
        &mut first_reorder,
        &mut first_queue,
        packet(header(257, 10, true), &fu_payload(0x45, 3), now),
    )?;

    // Then: the second viewer's full queue remains accounted and untouched.
    assert_eq!(metrics.snapshot().media_queue_packets.get(), 256);
    assert_eq!(metrics.snapshot().queue_drops.get(), 1);
    drop(second_queue);
    assert_eq!(metrics.snapshot().media_queue_packets.get(), 0);
    Ok(())
}

#[test]
fn queue_byte_limit_fires_before_packet_limit_independently()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: 128 large FU-A fragments occupy exactly 512 KiB.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(1, 20, false), &fu_payload(0x85, 4096), now),
    )?;
    for sequence in 2..=128 {
        push_packet(
            &mut reorder,
            &mut queue,
            packet(header(sequence, 20, false), &fu_payload(0x05, 4096), now),
        )?;
    }
    let full = metrics.snapshot();
    assert_eq!(full.media_queue_bytes, MEDIA_QUEUE_BYTE_LIMIT);
    assert_eq!(full.media_queue_packets.get(), 128);

    // When: one additional fragment would exceed bytes while packets remain below 256.
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(129, 20, true), &fu_payload(0x45, 4096), now),
    )?;

    // Then: byte pressure drops the whole frame and accounting returns to zero.
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.media_queue_packets.get(), 0);
    assert_eq!(snapshot.media_queue_bytes.get(), 0);
    assert_eq!(snapshot.queue_drops.get(), 1);
    Ok(())
}

#[test]
fn queue_timestamp_limit_drops_oldest_complete_frame_and_keeps_eight()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a zero-speed consumer leaves eight complete IDR frames queued.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    for index in 1..=MEDIA_QUEUE_TIMESTAMP_LIMIT.get() {
        push_packet(
            &mut reorder,
            &mut queue,
            packet(header(index, index, true), &[0x65, 0x01], now),
        )?;
    }
    assert_eq!(
        metrics.snapshot().media_queue_timestamps,
        MEDIA_QUEUE_TIMESTAMP_LIMIT
    );

    // When: a ninth complete IDR frame arrives without the consumer reading.
    let outcome = push_packet(
        &mut reorder,
        &mut queue,
        packet(header(9, 9, true), &[0x65, 0x09], now),
    )?;

    // Then: the oldest whole frame is discarded, PLI is triggered, and occupancy stays fixed.
    assert!(outcome.iter().any(|item| item.keyframe_request().is_some()));
    assert!(outcome.iter().any(|item| item.recovered()));
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.media_queue_timestamps.get(), 8);
    assert_eq!(snapshot.media_queue_packets.get(), 8);
    assert_eq!(snapshot.queue_drops.get(), 1);
    let timestamps = std::iter::from_fn(|| queue.pop_frame().transpose())
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|frame| frame.timestamp())
        .collect::<Vec<_>>();
    assert_eq!(timestamps, [2, 3, 4, 5, 6, 7, 8, 9]);
    Ok(())
}
