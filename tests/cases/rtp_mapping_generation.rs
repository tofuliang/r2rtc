use std::time::Instant;

use r2rtc::limits::Generation;
use r2rtc::media::{
    AcceptedIngressPacket, DynamicPayloadType, GenerationSeed, IngressRtpHeader, MapperError,
};

use super::{generation, mapper, packet};

#[test]
fn mapper_rejects_generation_reuse_before_late_packets_can_bind_reset_state()
-> Result<(), Box<dyn std::error::Error>> {
    let now = Instant::now();
    let mut rtp_mapper = mapper(96, generation(9, 99, GenerationSeed::new(10, 20, now)))?;
    let first = packet(
        IngressRtpHeader::new(125, 1, 10, 111, false),
        b"old-first",
        now,
    );
    rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(9), first))?;

    let reuse_error = rtp_mapper
        .reset_generation(generation(9, 199, GenerationSeed::new(900, 9000, now)))
        .err()
        .ok_or("generation reuse must be rejected")?;
    assert!(matches!(
        reuse_error,
        MapperError::GenerationNotAdvanced {
            active,
            requested
        } if active == Generation::new(9) && requested == Generation::new(9)
    ));
    let stale_error = rtp_mapper
        .reset_generation(generation(8, 198, GenerationSeed::new(800, 8000, now)))
        .err()
        .ok_or("older generation must be rejected")?;
    assert!(matches!(
        stale_error,
        MapperError::GenerationNotAdvanced {
            active,
            requested
        } if active == Generation::new(9) && requested == Generation::new(8)
    ));

    rtp_mapper.reset_generation(generation(10, 200, GenerationSeed::new(900, 9000, now)))?;
    let late = packet(
        IngressRtpHeader::new(125, 2, 20, 111, false),
        b"old-late",
        now,
    );
    let late_error = rtp_mapper
        .map_accepted(AcceptedIngressPacket::new(Generation::new(9), late))
        .err()
        .ok_or("late old-generation packet must be rejected")?;
    assert!(matches!(late_error, MapperError::GenerationMismatch { .. }));

    let replacement = packet(
        IngressRtpHeader::new(124, 1, 30, 222, true),
        b"replacement",
        now,
    );
    let mapped =
        rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(10), replacement))?;
    assert_eq!(
        rtp_mapper
            .bound_ingress_payload_type()
            .map(DynamicPayloadType::value),
        Some(124)
    );
    assert_eq!(*mapped.ssrc(), 200);
    assert_eq!(*mapped.sequence_number(), 900);
    Ok(())
}

#[test]
fn mapper_reports_generation_exhaustion_without_wrapping_identity()
-> Result<(), Box<dyn std::error::Error>> {
    let now = Instant::now();
    let mut rtp_mapper = mapper(96, generation(u64::MAX, 1, GenerationSeed::new(1, 1, now)))?;

    let error = rtp_mapper
        .reset_generation(generation(0, 2, GenerationSeed::new(2, 2, now)))
        .err()
        .ok_or("maximum generation must be exhausted")?;
    assert!(matches!(
        error,
        MapperError::GenerationExhausted { active } if active == Generation::new(u64::MAX)
    ));

    let packet = packet(
        IngressRtpHeader::new(96, 1, 1, 1, false),
        b"still-active",
        now,
    );
    let mapped = rtp_mapper.map_accepted(AcceptedIngressPacket::new(
        Generation::new(u64::MAX),
        packet,
    ))?;
    assert_eq!(*mapped.ssrc(), 1);
    assert_eq!(*mapped.sequence_number(), 1);
    Ok(())
}
