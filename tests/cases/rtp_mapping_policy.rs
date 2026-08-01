use std::time::{Duration, Instant};

use r2rtc::limits::Generation;
use r2rtc::media::{
    AcceptedIngressPacket, DynamicPayloadType, GenerationSeed, IngressRtpHeader, MapperError,
};

use super::{generation, mapper, packet};

#[test]
fn mapper_wallclock_never_moves_backward_for_reordered_arrivals()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: accepted packet order has monotonic arrivals 10 ms, 30 ms, then reordered 20 ms.
    let base = Instant::now();
    let wallclock = base + Duration::from_secs(1);
    let arrivals = [
        base + Duration::from_millis(10),
        base + Duration::from_millis(30),
        base + Duration::from_millis(20),
    ];
    let mut rtp_mapper = mapper(96, generation(1, 1, GenerationSeed::new(1, 1, wallclock)))?;

    // When: arrivals are rebased into the egress generation wallclock.
    let mut outputs = Vec::new();
    for (sequence, arrival) in (1_u64..=3).zip(arrivals) {
        let ingress = packet(
            IngressRtpHeader::new(96, sequence, 90_000, 44, false),
            b"x",
            arrival,
        );
        let mapped =
            rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(1), ingress))?;
        outputs.push(mapped.wallclock());
    }

    // Then: the reordered third packet is clamped to the last emitted wallclock.
    assert_eq!(
        outputs,
        [
            wallclock,
            wallclock + Duration::from_millis(20),
            wallclock + Duration::from_millis(20)
        ]
    );
    Ok(())
}

#[test]
fn mapper_rejects_static_illegal_and_stale_generation_packets_without_state_change()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a fresh generation and invalid payload values at both typed and packet boundaries.
    let now = Instant::now();
    let mut rtp_mapper = mapper(96, generation(2, 2, GenerationSeed::new(20, 30, now)))?;
    let static_packet = packet(IngressRtpHeader::new(95, 1, 1, 1, false), b"static", now);
    let stale_packet = packet(IngressRtpHeader::new(96, 2, 2, 1, false), b"stale", now);

    // When: invalid values are submitted.
    let static_error = rtp_mapper
        .map_accepted(AcceptedIngressPacket::new(
            Generation::new(2),
            static_packet,
        ))
        .err()
        .ok_or("static PT must be rejected")?;
    let stale_error = rtp_mapper
        .map_accepted(AcceptedIngressPacket::new(Generation::new(1), stale_packet))
        .err()
        .ok_or("stale generation must be rejected")?;

    // Then: errors are explicit, downstream PT cannot be illegal, and no sequence was consumed.
    assert!(matches!(
        static_error,
        MapperError::InvalidIngressPayloadType { observed: 95 }
    ));
    assert!(matches!(
        stale_error,
        MapperError::GenerationMismatch { .. }
    ));
    assert!(DynamicPayloadType::new(95).is_err());
    assert!(DynamicPayloadType::new(128).is_err());
    let valid = packet(IngressRtpHeader::new(96, 3, 3, 1, true), b"valid", now);
    let mapped = rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(2), valid))?;
    assert_eq!(*mapped.sequence_number(), 20);
    Ok(())
}

#[test]
fn mapper_rejects_source_ssrc_change_until_owner_starts_new_generation()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: one generation is bound to its first source SSRC.
    let now = Instant::now();
    let mut rtp_mapper = mapper(96, generation(3, 33, GenerationSeed::new(3, 3, now)))?;
    let first = packet(IngressRtpHeader::new(96, 1, 1, 100, false), b"a", now);
    rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(3), first))?;
    let changed = packet(IngressRtpHeader::new(96, 2, 2, 200, true), b"b", now);

    // When: source SSRC changes without a generation transition.
    let error = rtp_mapper
        .map_accepted(AcceptedIngressPacket::new(Generation::new(3), changed))
        .err()
        .ok_or("source SSRC change requires generation reset")?;

    // Then: the mapper rejects a mixed source and accepts it after an explicit seeded reset.
    assert!(matches!(
        error,
        MapperError::ConflictingSourceSsrc {
            bound: 100,
            observed: 200
        }
    ));
    rtp_mapper.reset_generation(generation(4, 44, GenerationSeed::new(4, 4, now)))?;
    let replacement = packet(IngressRtpHeader::new(96, 2, 2, 200, true), b"b", now);
    let mapped =
        rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(4), replacement))?;
    assert_eq!(*mapped.ssrc(), 44);
    assert_eq!(*mapped.sequence_number(), 4);
    Ok(())
}
