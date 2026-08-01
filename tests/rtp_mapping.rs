#![forbid(unsafe_code)]
#![doc = "Contracts for deterministic RTP generation mapping."]

use std::sync::Arc;
use std::time::{Duration, Instant};

use r2rtc::limits::Generation;
use r2rtc::media::{
    AcceptedIngressPacket, DynamicPayloadType, GenerationConfig, GenerationSeed, IngressPacket,
    IngressRtpHeader, MapperError, RtpGenerationMapper,
};
use str0m::rtp::Ssrc;

#[path = "support/rtp_fixture.rs"]
#[doc = "Typed RTP fixture test support."]
pub mod rtp_fixture;

#[path = "cases/rtp_mapping_edges.rs"]
mod rtp_mapping_edges;

#[path = "cases/rtp_mapping_policy.rs"]
mod rtp_mapping_policy;

#[path = "cases/rtp_mapping_generation.rs"]
mod rtp_mapping_generation;

use rtp_fixture::{
    FixtureClass, Marker, ObservedPacket, RtpPacketFixture, compare_payload_marker, load_corpus,
};

#[test]
fn mapper_binds_actual_pt_125_and_maps_to_negotiated_downstream_pt()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: SDP selected PT 96, authenticated ingress observed PT 125, and egress negotiated 102.
    let corpus = load_corpus()?;
    let fixture = corpus
        .get(FixtureClass::PayloadTypeMismatch)
        .ok_or("missing PT mismatch fixture")?;
    assert_eq!(corpus.len(), 12);
    assert_eq!(corpus.iter().count(), 12);
    assert_eq!(fixture.name(), "payload_type_mismatch");
    assert_eq!(fixture.class(), FixtureClass::PayloadTypeMismatch);
    assert_eq!(fixture.sdp_payload_type().value(), 96);
    let source = fixture.packets().first().ok_or("missing RTP packet")?;
    let wallclock = Instant::now();
    let arrival = wallclock + Duration::from_millis(40);
    let payload = Arc::<[u8]>::from(source.payload());
    let mut rtp_mapper = mapper(
        102,
        generation(
            1,
            0xaaaa_0001,
            GenerationSeed::new(40_000, 0xffff_ff00, wallclock),
        ),
    )?;

    // When: the accepted packet crosses the post-reorder mapper boundary.
    let ingress = IngressPacket::new(header(source), Arc::clone(&payload), arrival);
    let mapped =
        rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(1), ingress))?;

    // Then: actual ingress PT is bound while egress identity and opaque bytes are application-owned.
    assert_eq!(
        rtp_mapper
            .bound_ingress_payload_type()
            .map(DynamicPayloadType::value),
        Some(125)
    );
    assert_eq!(mapped.payload_type().value(), 102);
    assert_eq!(*mapped.ssrc(), 0xaaaa_0001);
    assert_eq!(*mapped.sequence_number(), 40_000);
    assert_eq!(mapped.timestamp(), 0xffff_ff00);
    assert_eq!(mapped.wallclock(), wallclock);
    assert_eq!(mapped.marker(), source.marker().value());
    assert_eq!(&**mapped.payload(), source.payload());
    assert!(Arc::ptr_eq(mapped.payload(), &payload));
    Ok(())
}

#[test]
fn mapper_preserves_nondecodable_payload_and_marker_without_inspection()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: an intentionally non-decodable authenticated payload.
    let corpus = load_corpus()?;
    let fixture = corpus
        .get(FixtureClass::OpaqueNonDecodable)
        .ok_or("missing opaque fixture")?;
    let source = fixture.packets().first().ok_or("missing RTP packet")?;
    let now = Instant::now();
    let payload = Arc::<[u8]>::from(source.payload());
    let mut rtp_mapper = mapper(96, generation(7, 77, GenerationSeed::new(900, 1234, now)))?;

    // When: the mapper receives the opaque packet.
    let ingress = IngressPacket::new(header(source), Arc::clone(&payload), now);
    let mapped =
        rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(7), ingress))?;

    // Then: no codec operation changes either payload storage or marker state.
    assert_eq!(&**mapped.payload(), source.payload());
    assert_eq!(mapped.marker(), source.marker().value());
    assert!(Arc::ptr_eq(mapped.payload(), &payload));
    let comparison = compare_payload_marker(
        source,
        ObservedPacket::new(mapped.payload(), Marker::new(mapped.marker())),
    )?;
    assert_eq!(
        comparison.payload_hash().value(),
        source.payload_hash().value()
    );
    assert_eq!(comparison.marker(), source.marker());
    Ok(())
}

#[test]
fn mapper_resets_pt_sequence_timestamp_wallclock_and_ssrc_for_generation_change()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: two source SSRCs belong to distinct source and SDP-created egress generations.
    let corpus = load_corpus()?;
    let fixture = corpus
        .get(FixtureClass::SsrcChange)
        .ok_or("missing SSRC fixture")?;
    let mut packets = fixture.packets().iter();
    let first = packets.next().ok_or("missing first RTP packet")?;
    let second = packets.next().ok_or("missing second RTP packet")?;
    let first_clock = Instant::now();
    let second_clock = first_clock + Duration::from_secs(10);
    let mut rtp_mapper = mapper(
        110,
        generation(
            10,
            0x1111_1111,
            GenerationSeed::new(65_000, 500, first_clock),
        ),
    )?;
    let first_mapped = rtp_mapper.map_accepted(accepted(10, first, first_clock))?;

    // When: the owner starts a new mapping generation with a new SDP stream SSRC and seed.
    rtp_mapper.reset_generation(generation(
        11,
        0x2222_2222,
        GenerationSeed::new(9, 9000, second_clock),
    ))?;
    let second_mapped = rtp_mapper.map_accepted(accepted(11, second, second_clock))?;

    // Then: every generation-owned coordinate restarts from the supplied values.
    assert_eq!(*first_mapped.ssrc(), 0x1111_1111);
    assert_eq!(*first_mapped.sequence_number(), 65_000);
    assert_eq!(first_mapped.timestamp(), 500);
    assert_eq!(*second_mapped.ssrc(), 0x2222_2222);
    assert_eq!(*second_mapped.sequence_number(), 9);
    assert_eq!(second_mapped.timestamp(), 9000);
    assert_eq!(second_mapped.wallclock(), second_clock);
    Ok(())
}

#[test]
fn mapper_rejects_conflicting_actual_pt_without_consuming_sequence()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: PT 125 is the first approved dynamic payload in a generation.
    let now = Instant::now();
    let mut rtp_mapper = mapper(96, generation(1, 99, GenerationSeed::new(700, 800, now)))?;
    let first = packet(IngressRtpHeader::new(125, 1, 10, 55, false), b"first", now);
    let conflict = packet(
        IngressRtpHeader::new(124, 2, 10, 55, false),
        b"conflict",
        now,
    );
    let valid = packet(IngressRtpHeader::new(125, 3, 10, 55, true), b"valid", now);
    let first_mapped =
        rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(1), first))?;

    // When: a second actual dynamic PT is presented before another valid packet.
    let error = rtp_mapper
        .map_accepted(AcceptedIngressPacket::new(Generation::new(1), conflict))
        .err()
        .ok_or("conflicting PT must fail the session mapping")?;
    let valid_mapped =
        rtp_mapper.map_accepted(AcceptedIngressPacket::new(Generation::new(1), valid))?;

    // Then: the conflict is explicit and does not create a sequence hole.
    assert!(matches!(
        error,
        MapperError::ConflictingPayloadType {
            bound: 125,
            observed: 124
        }
    ));
    assert_eq!(*first_mapped.sequence_number(), 700);
    assert_eq!(*valid_mapped.sequence_number(), 701);
    Ok(())
}

fn mapper(
    downstream_pt: u8,
    generation: GenerationConfig,
) -> Result<RtpGenerationMapper, Box<dyn std::error::Error>> {
    Ok(RtpGenerationMapper::new(
        DynamicPayloadType::new(downstream_pt)?,
        generation,
    ))
}

fn generation(number: u64, egress_ssrc: u32, seed: GenerationSeed) -> GenerationConfig {
    GenerationConfig::new(Generation::new(number), Ssrc::from(egress_ssrc), seed)
}

fn accepted(
    generation_number: u64,
    source: &RtpPacketFixture,
    arrival: Instant,
) -> AcceptedIngressPacket {
    AcceptedIngressPacket::new(
        Generation::new(generation_number),
        packet(header(source), source.payload(), arrival),
    )
}

fn packet(header: IngressRtpHeader, payload: &[u8], arrival: Instant) -> IngressPacket {
    IngressPacket::new(header, Arc::<[u8]>::from(payload), arrival)
}

fn header(source: &RtpPacketFixture) -> IngressRtpHeader {
    IngressRtpHeader::new(
        source.payload_type().value(),
        u64::from(source.sequence()),
        u64::from(source.timestamp()),
        source.ssrc(),
        source.marker().value(),
    )
}
