use std::time::{Duration, Instant};

use r2rtc::media::{EgressFeedback, FeedbackCoalescer};
use r2rtc::metrics::Metrics;

use super::media_queue_fixture::{GENERATION, fu_payload, header, owners, packet, push_packet};
use super::queue_high_water::QueueHighWater;

struct TimestampBoundary {
    metrics: Metrics,
    post_overflow_timestamps: u64,
    pli_observed: bool,
    recovered: bool,
}

fn exercise_packet_boundary(
    high_water: &mut QueueHighWater,
    now: Instant,
) -> Result<Metrics, Box<dyn std::error::Error>> {
    let metrics = Metrics::new();
    {
        let (mut reorder, mut queue) = owners(&metrics);
        push_packet(
            &mut reorder,
            &mut queue,
            packet(header(1, 1, false), &fu_payload(0x85, 3), now),
        )?;
        high_water.observe(&metrics);
        for sequence in 2..=257 {
            let fragment = if sequence == 257 { 0x45 } else { 0x05 };
            push_packet(
                &mut reorder,
                &mut queue,
                packet(
                    header(sequence, 1, sequence == 257),
                    &fu_payload(fragment, 3),
                    now,
                ),
            )?;
            high_water.observe(&metrics);
        }
    }
    Ok(metrics)
}

fn exercise_byte_boundary(
    high_water: &mut QueueHighWater,
    now: Instant,
) -> Result<Metrics, Box<dyn std::error::Error>> {
    let metrics = Metrics::new();
    {
        let (mut reorder, mut queue) = owners(&metrics);
        push_packet(
            &mut reorder,
            &mut queue,
            packet(header(1, 1, false), &fu_payload(0x85, 4096), now),
        )?;
        high_water.observe(&metrics);
        for sequence in 2..=129 {
            let fragment = if sequence == 129 { 0x45 } else { 0x05 };
            push_packet(
                &mut reorder,
                &mut queue,
                packet(
                    header(sequence, 1, sequence == 129),
                    &fu_payload(fragment, 4096),
                    now,
                ),
            )?;
            high_water.observe(&metrics);
        }
    }
    Ok(metrics)
}

fn exercise_timestamp_boundary(
    high_water: &mut QueueHighWater,
    now: Instant,
) -> Result<TimestampBoundary, Box<dyn std::error::Error>> {
    let metrics = Metrics::new();
    let mut feedback = FeedbackCoalescer::new(GENERATION);
    let mut pli_triggered = false;
    let mut recovered = false;
    let post_overflow_timestamps;
    {
        let (mut reorder, mut queue) = owners(&metrics);
        for index in 1..=9 {
            let outcomes = push_packet(
                &mut reorder,
                &mut queue,
                packet(header(index, index, true), &[0x65, 1], now),
            )?;
            for outcome in outcomes {
                if let Some(event) = outcome.keyframe_request() {
                    feedback.record(event)?;
                    pli_triggered = true;
                }
                recovered |= outcome.recovered();
            }
            high_water.observe(&metrics);
        }
        post_overflow_timestamps = metrics.snapshot().media_queue_timestamps.get();
    }
    let kind = feedback
        .take_due(now)
        .map(r2rtc::media::UpstreamKeyframeRequest::kind)
        .ok_or("queue loss PLI missing")?;
    Ok(TimestampBoundary {
        post_overflow_timestamps,
        metrics,
        pli_observed: pli_triggered && kind == EgressFeedback::Pli,
        recovered,
    })
}

#[test]
fn zero_speed_consumer_observes_all_capacity_boundaries() -> Result<(), Box<dyn std::error::Error>>
{
    // Given: three real production queues whose consumers never call pop_frame while filling.
    let now = Instant::now();
    let mut high_water = QueueHighWater::default();

    // When: packet, byte, and timestamp capacities are independently reached and interrupted.
    let packet_metrics = exercise_packet_boundary(&mut high_water, now)?;
    let byte_metrics = exercise_byte_boundary(&mut high_water, now)?;
    let timestamp = exercise_timestamp_boundary(&mut high_water, now)?;

    // Then: observed high-water marks reach each boundary and post-overflow usage stays bounded.
    let frame_level_drops = packet_metrics.snapshot().queue_drops.get()
        + byte_metrics.snapshot().queue_drops.get()
        + timestamp.metrics.snapshot().queue_drops.get();
    let bounded_post_overflow = packet_metrics.snapshot().media_queue_packets.get() == 0
        && byte_metrics.snapshot().media_queue_bytes.get() == 0
        && timestamp.post_overflow_timestamps == 8;
    high_water.validate()?;
    assert_eq!(frame_level_drops, 3);
    assert!(timestamp.pli_observed);
    assert!(timestamp.recovered);
    assert!(bounded_post_overflow);
    Ok(())
}

#[test]
fn queue_high_water_rejects_missing_or_incomplete_observations() {
    // Given: no queue operation, or only an empty queue snapshot, has been observed.
    let missing = QueueHighWater::default();
    let metrics = Metrics::new();
    let mut incomplete = QueueHighWater::default();
    incomplete.observe(&metrics);

    // When/Then: neither incomplete observation satisfies the runtime contract.
    assert!(missing.validate().is_err());
    assert!(incomplete.validate().is_err());
}

#[test]
fn repeated_interruptions_cleanup_synchronously() -> Result<(), Box<dyn std::error::Error>> {
    // Given: repeated queue owners are interrupted with buffered media.
    let started = Instant::now();
    for _ in 0..3 {
        let metrics = Metrics::new();
        let (mut reorder, mut queue) = owners(&metrics);
        let now = Instant::now();
        push_packet(
            &mut reorder,
            &mut queue,
            packet(header(1, 1, false), &[0x7c, 0x85, 1], now),
        )?;

        // When: cancellation runs while the consumer remains stopped.
        reorder.cancel()?;
        queue.cancel()?;

        // Then: synchronous ownership leaves no task or metric residue.
        assert_eq!(reorder.buffered_packets().get(), 0);
        assert_eq!(metrics.snapshot().media_queue_packets.get(), 0);
    }
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(3));
    Ok(())
}
