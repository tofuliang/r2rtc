use std::time::{Duration, Instant};

use r2rtc::media::{EgressFeedback, FeedbackCoalescer};
use r2rtc::metrics::Metrics;

use super::media_queue_fixture::{
    GENERATION, enqueue_batch, fixture_packet, header, owners, packet,
};
use super::rtp_fixture::{FixtureClass, load_corpus};

#[test]
fn queue_accepts_single_nalu_stap_a_and_complete_fu_a_frames()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: the fixture corpus contains each supported H.264 packetization mode.
    let corpus = load_corpus()?;
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    let classes = [FixtureClass::SingleNalu, FixtureClass::StapA];
    for (offset, class) in classes.into_iter().enumerate() {
        let source = corpus.get(class).ok_or("missing fixture")?.packets();
        let sequence = 100_u64 + u64::try_from(offset)?;
        let source_packet = source.first().ok_or("missing fixture packet")?;
        let batch = reorder.push(GENERATION, fixture_packet(source_packet, sequence, now))?;
        enqueue_batch(&mut queue, batch.into_packets())?;
    }
    for (offset, class) in [
        FixtureClass::FuAStart,
        FixtureClass::FuAMiddle,
        FixtureClass::FuAEnd,
    ]
    .into_iter()
    .enumerate()
    {
        let source = corpus.get(class).ok_or("missing FU-A fixture")?.packets();
        let sequence = 102_u64 + u64::try_from(offset)?;
        let source_packet = source.first().ok_or("missing FU-A packet")?;
        let batch = reorder.push(GENERATION, fixture_packet(source_packet, sequence, now))?;
        enqueue_batch(&mut queue, batch.into_packets())?;
    }

    // When: the consumer removes complete frames rather than packet tails.
    let first = queue.pop_frame()?.ok_or("single NALU frame missing")?;
    let second = queue.pop_frame()?.ok_or("STAP-A frame missing")?;
    let third = queue.pop_frame()?.ok_or("FU-A frame missing")?;

    // Then: frame grouping and IDR detection match the fixture payloads without decoding.
    assert_eq!(first.packets().len(), 1);
    assert!(first.is_idr());
    assert_eq!(second.packets().len(), 1);
    assert!(!second.is_idr());
    assert_eq!(third.packets().len(), 3);
    assert!(third.is_idr());
    assert!(queue.pop_frame()?.is_none());
    Ok(())
}

#[test]
fn queue_suppresses_incomplete_fu_a_tail_and_recovers_on_next_complete_idr()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a FU-A start is followed by a sequence gap before its end fragment.
    let corpus = load_corpus()?;
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    let start = corpus
        .get(FixtureClass::FuAStart)
        .ok_or("missing FU-A start")?
        .packets()
        .first()
        .ok_or("missing FU-A start packet")?;
    let end = corpus
        .get(FixtureClass::FuAEnd)
        .ok_or("missing FU-A end")?
        .packets()
        .first()
        .ok_or("missing FU-A end packet")?;
    let idr = corpus
        .get(FixtureClass::SingleNalu)
        .ok_or("missing IDR")?
        .packets()
        .first()
        .ok_or("missing IDR packet")?;
    enqueue_batch(
        &mut queue,
        reorder
            .push(GENERATION, fixture_packet(start, 10, now))?
            .into_packets(),
    )?;
    reorder.push(GENERATION, fixture_packet(end, 12, now))?;

    // When: the 50 ms gap expires, then one complete IDR arrives at the next timestamp.
    let gap = reorder.flush_due(now + Duration::from_millis(50))?;
    let outcomes = enqueue_batch(&mut queue, gap.into_packets())?;
    let signal = outcomes
        .iter()
        .find_map(|outcome| outcome.keyframe_request())
        .ok_or("loss did not request a keyframe")?;
    let idr_outcomes = enqueue_batch(
        &mut queue,
        reorder
            .push(GENERATION, fixture_packet(idr, 13, now))?
            .into_packets(),
    )?;

    // Then: no corrupt tail is visible, the signal is PLI, and recovery is exactly the IDR.
    let mut feedback = FeedbackCoalescer::new(GENERATION);
    feedback.record(signal)?;
    assert_eq!(
        feedback.take_due(now).ok_or("PLI missing")?.kind(),
        EgressFeedback::Pli
    );
    assert!(idr_outcomes.iter().any(|outcome| outcome.recovered()));
    let recovered = queue.pop_frame()?.ok_or("recovered IDR missing")?;
    assert!(recovered.is_idr());
    assert_eq!(recovered.timestamp(), u64::from(idr.timestamp()));
    assert!(queue.pop_frame()?.is_none());
    Ok(())
}

#[test]
fn queue_rejects_malformed_h264_and_marker_anomalies_without_panicking()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: malformed metadata includes empty payload, truncated STAP-A, and marked FU-A start.
    let metrics = Metrics::new();
    let (mut reorder, mut queue) = owners(&metrics);
    let now = Instant::now();
    let malformed = [
        packet(header(1, 1, true), b"", now),
        packet(header(2, 2, true), &[0x78, 0x00], now),
        packet(header(3, 3, true), &[0x7c, 0x85, 0x01], now),
    ];

    // When: each malformed packet crosses the real reorder and queue surfaces.
    let mut requests = 0_u64;
    for input in malformed {
        for outcome in enqueue_batch(&mut queue, reorder.push(GENERATION, input)?.into_packets())? {
            requests += u64::from(outcome.keyframe_request().is_some());
        }
    }

    // Then: no frame escapes, repeated corruption is coalesced, and frame drops are truthful.
    assert!(queue.pop_frame()?.is_none());
    assert_eq!(requests, 1);
    assert_eq!(metrics.snapshot().queue_drops.get(), 3);
    assert!(queue.waiting_for_idr());
    Ok(())
}
