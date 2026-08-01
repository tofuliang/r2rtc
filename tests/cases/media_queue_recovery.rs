use std::time::Instant;

use r2rtc::media::{MediaQueue, QueueOutcome, RtpReorderBuffer};
use r2rtc::metrics::Metrics;

use super::media_queue_fixture::{fu_payload, header, owners, packet, push_packet};

fn trigger_timestamp_capacity_loss(
    reorder: &mut RtpReorderBuffer<'_>,
    queue: &mut MediaQueue<'_>,
    now: Instant,
) -> Result<Vec<QueueOutcome>, Box<dyn std::error::Error>> {
    for timestamp in 1..=8 {
        push_packet(
            reorder,
            queue,
            packet(header(timestamp, timestamp, true), &[0x61, 1], now),
        )?;
    }
    push_packet(reorder, queue, packet(header(9, 9, true), &[0x61, 1], now))
}

#[test]
fn capacity_loss_purges_exact_seven_queued_non_idr_frames() -> Result<(), Box<dyn std::error::Error>>
{
    // Given: eight complete non-IDR frames fill the timestamp queue.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();

    // When: a ninth non-IDR frame forces the oldest frame out and continuity is lost.
    let outcomes = trigger_timestamp_capacity_loss(&mut reorder, &mut queue, now)?;

    // Then: the seven dependent frames that previously leaked are no longer visible.
    assert!(
        outcomes
            .iter()
            .any(|outcome| outcome.keyframe_request().is_some())
    );
    assert!(queue.waiting_for_idr());
    assert!(queue.pop_frame()?.is_none());
    assert_eq!(metrics.snapshot().media_queue_timestamps.get(), 0);
    Ok(())
}

#[test]
fn waiting_for_idr_suppresses_new_non_idr_frames() -> Result<(), Box<dyn std::error::Error>> {
    // Given: malformed media puts an otherwise empty queue into recovery.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(1, 1, true), &[], now),
    )?;

    // When: a new complete P frame arrives while the queue waits for an IDR.
    let outcomes = push_packet(
        &mut reorder,
        &mut queue,
        packet(header(2, 2, true), &[0x61, 2], now),
    )?;

    // Then: it is dropped without recovery or downstream visibility.
    assert!(outcomes.iter().all(|outcome| !outcome.recovered()));
    assert!(queue.waiting_for_idr());
    assert!(queue.pop_frame()?.is_none());
    Ok(())
}

#[test]
fn incomplete_and_malformed_idr_do_not_end_recovery() -> Result<(), Box<dyn std::error::Error>> {
    // Given: the queue is waiting for a complete valid IDR.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(1, 1, true), &[], now),
    )?;

    // When: an incomplete IDR FU-A start and a malformed IDR packet arrive.
    let incomplete = push_packet(
        &mut reorder,
        &mut queue,
        packet(header(2, 2, false), &fu_payload(0x85, 3), now),
    )?;
    let malformed = push_packet(
        &mut reorder,
        &mut queue,
        packet(header(3, 3, true), &[0x7c, 0xc5, 1], now),
    )?;

    // Then: neither input recovers the queue or exposes a frame.
    assert!(incomplete.iter().all(|outcome| !outcome.recovered()));
    assert!(malformed.iter().all(|outcome| !outcome.recovered()));
    assert!(queue.waiting_for_idr());
    assert!(queue.pop_frame()?.is_none());
    Ok(())
}

#[test]
fn first_complete_idr_is_first_visible_frame_after_capacity_loss()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: capacity loss has invalidated seven queued P frames.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    trigger_timestamp_capacity_loss(&mut reorder, &mut queue, now)?;
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(10, 10, true), &[0x61, 10], now),
    )?;
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(11, 11, false), &fu_payload(0x85, 3), now),
    )?;
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(12, 12, true), &[0x7c, 0xc5, 1], now),
    )?;

    // When: the first complete valid IDR arrives.
    let outcomes = push_packet(
        &mut reorder,
        &mut queue,
        packet(header(13, 13, true), &[0x65, 13], now),
    )?;

    // Then: it ends recovery and is the first and only visible frame.
    assert!(outcomes.iter().any(|outcome| outcome.recovered()));
    assert!(!queue.waiting_for_idr());
    let recovered = queue.pop_frame()?.ok_or("complete IDR was not queued")?;
    assert!(recovered.is_idr());
    assert_eq!(recovered.timestamp(), 13);
    assert!(queue.pop_frame()?.is_none());
    Ok(())
}

#[test]
fn parameter_sets_can_prefix_recovery_idr() -> Result<(), Box<dyn std::error::Error>> {
    // Given: malformed media puts the queue into IDR recovery.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(1, 1, true), &[], now),
    )?;

    // When: cam_app emits SPS, PPS, then IDR under one RTP timestamp.
    let mut outcomes = push_packet(
        &mut reorder,
        &mut queue,
        packet(header(2, 2, false), &[0x67, 0x64, 0, 0x1f], now),
    )?;
    outcomes.extend(push_packet(
        &mut reorder,
        &mut queue,
        packet(header(3, 2, false), &[0x68, 0xee], now),
    )?);
    outcomes.extend(push_packet(
        &mut reorder,
        &mut queue,
        packet(header(4, 2, true), &[0x65, 1], now),
    )?);

    // Then: the complete self-describing IDR ends recovery as one frame.
    assert!(outcomes.iter().any(|outcome| outcome.recovered()));
    assert!(!queue.waiting_for_idr());
    let recovered = queue.pop_frame()?.ok_or("prefixed IDR was not queued")?;
    assert!(recovered.is_idr());
    assert_eq!(recovered.timestamp(), 2);
    assert_eq!(recovered.packets().len(), 3);
    Ok(())
}
