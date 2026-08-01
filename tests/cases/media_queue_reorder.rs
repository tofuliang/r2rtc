use std::time::{Duration, Instant};

use r2rtc::limits::{DropCount, Generation};
use r2rtc::media::{PacketContinuity, ReorderError, RtpReorderBuffer};
use r2rtc::metrics::Metrics;

use super::media_queue_fixture::{GENERATION, header, packet};

#[test]
fn reorder_restores_order_across_extended_sequence_wrap() -> Result<(), Box<dyn std::error::Error>>
{
    // Given: authenticated extended sequence numbers straddle the 16-bit wire wrap.
    let metrics = Metrics::new();
    let mut reorder = RtpReorderBuffer::new(GENERATION, &metrics);
    let now = Instant::now();
    let first = reorder.push(GENERATION, packet(header(65_534, 1, false), b"a", now))?;
    let gap = reorder.push(GENERATION, packet(header(65_536, 1, false), b"c", now))?;

    // When: the missing packet arrives, followed by the next wrapped packet.
    let restored = reorder.push(GENERATION, packet(header(65_535, 1, false), b"b", now))?;
    let last = reorder.push(GENERATION, packet(header(65_537, 1, true), b"d", now))?;

    // Then: output order is contiguous and no loss signal or drop is recorded.
    assert_eq!(first.sequences(), [65_534]);
    assert!(gap.is_empty());
    assert_eq!(restored.sequences(), [65_535, 65_536]);
    assert_eq!(last.sequences(), [65_537]);
    assert_eq!(metrics.snapshot().reorder_drops, DropCount::new(0));
    Ok(())
}

#[test]
fn reorder_releases_gap_at_exact_fifty_millisecond_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: sequence 11 is absent while sequence 12 waits in the bounded window.
    let metrics = Metrics::new();
    let mut reorder = RtpReorderBuffer::new(GENERATION, &metrics);
    let now = Instant::now();
    reorder.push(GENERATION, packet(header(10, 1, false), b"a", now))?;
    reorder.push(GENERATION, packet(header(12, 1, true), b"c", now))?;

    // When: the owner checks immediately before and at the exact 50 ms boundary.
    let early = reorder.flush_due(now + Duration::from_millis(49))?;
    let due = reorder.flush_due(now + Duration::from_millis(50))?;

    // Then: the packet remains held before the boundary and is released with one gap at it.
    assert!(early.is_empty());
    assert_eq!(due.sequences(), [12]);
    assert_eq!(
        due.packets()
            .first()
            .map(r2rtc::media::ReorderOutput::continuity),
        Some(PacketContinuity::Gap)
    );
    assert_eq!(metrics.snapshot().reorder_drops, DropCount::new(1));
    Ok(())
}

#[test]
fn reorder_holds_sixty_four_packets_and_never_a_sixty_fifth()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: one missing packet and a window filled to the exact packet limit.
    let metrics = Metrics::new();
    let mut reorder = RtpReorderBuffer::new(GENERATION, &metrics);
    let now = Instant::now();
    reorder.push(GENERATION, packet(header(0, 1, false), b"a", now))?;
    for sequence in 2..=65 {
        let held = reorder.push(GENERATION, packet(header(sequence, 1, false), b"x", now))?;
        assert!(held.is_empty());
    }
    assert_eq!(reorder.buffered_packets().get(), 64);

    // When: a sixty-fifth future packet arrives.
    let released = reorder.push(GENERATION, packet(header(66, 1, true), b"z", now))?;

    // Then: the gap is declared without ever retaining more than 64 packets.
    assert_eq!(released.packets().len(), 65);
    assert_eq!(
        released
            .packets()
            .first()
            .map(r2rtc::media::ReorderOutput::continuity),
        Some(PacketContinuity::Gap)
    );
    assert_eq!(reorder.buffered_packets().get(), 0);
    assert_eq!(metrics.snapshot().reorder_drops, DropCount::new(1));
    Ok(())
}

#[test]
fn reorder_drops_duplicate_and_late_packets_without_reemission()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: sequence 20 was already emitted and sequence 22 is buffered once.
    let metrics = Metrics::new();
    let mut reorder = RtpReorderBuffer::new(GENERATION, &metrics);
    let now = Instant::now();
    reorder.push(GENERATION, packet(header(20, 1, false), b"a", now))?;
    reorder.push(GENERATION, packet(header(22, 1, true), b"c", now))?;

    // When: one late packet and one buffered duplicate arrive.
    let late = reorder.push(GENERATION, packet(header(20, 1, false), b"a", now))?;
    let duplicate = reorder.push(GENERATION, packet(header(22, 1, true), b"c", now))?;

    // Then: neither is emitted or retained and both are counted as reorder drops.
    assert!(late.is_empty());
    assert!(duplicate.is_empty());
    assert_eq!(reorder.buffered_packets().get(), 1);
    assert_eq!(metrics.snapshot().reorder_drops, DropCount::new(2));
    Ok(())
}

#[test]
fn reorder_generation_reset_rejects_stale_packets_and_clears_window()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: an old generation owns one buffered future packet.
    let metrics = Metrics::new();
    let mut reorder = RtpReorderBuffer::new(GENERATION, &metrics);
    let now = Instant::now();
    reorder.push(GENERATION, packet(header(1, 1, false), b"a", now))?;
    reorder.push(GENERATION, packet(header(3, 1, true), b"c", now))?;
    let next = Generation::new(16);

    // When: ownership advances and an old packet arrives after reset.
    reorder.reset_generation(next)?;
    let stale = reorder.push(GENERATION, packet(header(2, 1, true), b"b", now));

    // Then: old buffered state is gone and stale generation ownership is typed.
    assert_eq!(reorder.buffered_packets().get(), 0);
    assert!(matches!(
        stale,
        Err(ReorderError::GenerationMismatch { active, observed })
            if active == next && observed == GENERATION
    ));
    Ok(())
}
