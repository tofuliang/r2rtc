use std::time::Instant;

use r2rtc::limits::Generation;
use r2rtc::media::{QueueError, ReorderError};
use r2rtc::metrics::Metrics;

use super::media_queue_fixture::{GENERATION, header, owners, packet, push_packet};

#[test]
fn queue_reset_cancels_buffered_frames_and_rejects_stale_generation()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: one old-generation complete frame is queued.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(1, 1, true), &[0x65, 1], now),
    )?;
    let next = Generation::new(16);

    // When: both owners reset and an old-generation reorder output reaches the queue.
    let stale_output = reorder.push(GENERATION, packet(header(2, 2, true), &[0x65, 2], now))?;
    reorder.reset_generation(next)?;
    queue.reset_generation(next)?;
    let stale = stale_output
        .into_packets()
        .into_iter()
        .next()
        .ok_or("stale output missing")?;
    let error = queue.enqueue(stale);

    // Then: reset releases all accounting and stale ownership is rejected.
    assert!(matches!(
        error,
        Err(QueueError::GenerationMismatch { active, observed })
            if active == next && observed == GENERATION
    ));
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.media_queue_packets.get(), 0);
    assert_eq!(snapshot.media_queue_bytes.get(), 0);
    assert_eq!(snapshot.media_queue_timestamps.get(), 0);
    Ok(())
}

#[test]
fn cancel_is_idempotent_and_leaves_no_queue_accounting() -> Result<(), Box<dyn std::error::Error>> {
    // Given: reorder and queue owners both hold media state.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    push_packet(
        &mut reorder,
        &mut queue,
        packet(header(1, 1, false), &[0x7c, 0x85, 1], now),
    )?;
    reorder.push(GENERATION, packet(header(3, 1, true), &[0x7c, 0x45], now))?;

    // When: cancellation is repeated to model interrupted shutdown.
    reorder.cancel()?;
    queue.cancel()?;
    reorder.cancel()?;
    queue.cancel()?;

    // Then: no state, packet, byte, or timestamp remains owned.
    assert_eq!(reorder.buffered_packets().get(), 0);
    assert!(queue.pop_frame()?.is_none());
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.media_queue_packets.get(), 0);
    assert_eq!(snapshot.media_queue_bytes.get(), 0);
    assert_eq!(snapshot.media_queue_timestamps.get(), 0);
    Ok(())
}

#[test]
fn generation_must_advance_for_both_owners() {
    // Given: active generation 15 owns both state machines.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);

    // When: callers attempt reused and older resets.
    let reorder_reused = reorder.reset_generation(GENERATION);
    let queue_older = queue.reset_generation(Generation::new(14));

    // Then: both failures are typed and preserve active ownership.
    assert!(matches!(
        reorder_reused,
        Err(ReorderError::GenerationNotAdvanced { active, requested })
            if active == GENERATION && requested == GENERATION
    ));
    assert!(matches!(
        queue_older,
        Err(QueueError::GenerationNotAdvanced { active, requested })
            if active == GENERATION && requested == Generation::new(14)
    ));
}
