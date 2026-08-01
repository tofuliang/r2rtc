use std::time::Instant;

use r2rtc::media::GenerationSeed;

use super::rtp_fixture::{FixtureClass, load_corpus};
use super::{accepted, generation, mapper};

#[test]
fn mapper_sequence_wraps_on_wire_after_reorder_and_drop_decisions()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: the accepted sequence starts at 65534 and source gaps are already resolved upstream.
    let corpus = load_corpus()?;
    let fixture = corpus
        .get(FixtureClass::SequenceWrap)
        .ok_or("missing sequence wrap fixture")?;
    let now = Instant::now();
    let mut rtp_mapper = mapper(96, generation(1, 1, GenerationSeed::new(65_534, 0, now)))?;

    // When: four accepted packets are mapped in decision order.
    let mapped = fixture
        .packets()
        .iter()
        .map(|source| rtp_mapper.map_accepted(accepted(1, source, now)))
        .collect::<Result<Vec<_>, _>>()?;

    // Then: application sequence identity is contiguous and its RTP header view wraps.
    let extended = mapped
        .iter()
        .map(|packet| *packet.sequence_number())
        .collect::<Vec<_>>();
    let wire = mapped
        .iter()
        .map(|packet| packet.sequence_number().as_u16())
        .collect::<Vec<_>>();
    assert_eq!(extended, [65_534, 65_535, 65_536, 65_537]);
    assert_eq!(wire, [65_534, 65_535, 0, 1]);
    Ok(())
}

#[test]
fn mapper_preserves_90khz_timestamp_delta_modulo_wrap() -> Result<(), Box<dyn std::error::Error>> {
    // Given: ingress timestamps cross 2^32 and the generation offset is also near wrap.
    let corpus = load_corpus()?;
    let fixture = corpus
        .get(FixtureClass::TimestampWrap)
        .ok_or("missing timestamp wrap fixture")?;
    let now = Instant::now();
    let mut rtp_mapper = mapper(
        96,
        generation(1, 1, GenerationSeed::new(10, u32::MAX - 1, now)),
    )?;

    // When: the wrap fixture is mapped without decoding.
    let timestamps = fixture
        .packets()
        .iter()
        .map(|source| {
            rtp_mapper
                .map_accepted(accepted(1, source, now))
                .map(|packet| packet.timestamp())
        })
        .collect::<Result<Vec<_>, _>>()?;

    // Then: every 90 kHz delta is preserved modulo the RTP timestamp space.
    assert_eq!(timestamps, [u32::MAX - 1, u32::MAX, 0, 1]);
    Ok(())
}

#[test]
fn mapper_assigns_sequence_in_caller_selected_reorder_order()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: arrival order is 4000, 4002, 4001, while queue policy selects 4000, 4001, 4002.
    let corpus = load_corpus()?;
    let fixture = corpus
        .get(FixtureClass::Reorder)
        .ok_or("missing reorder fixture")?;
    let now = Instant::now();
    let mut rtp_mapper = mapper(96, generation(1, 1, GenerationSeed::new(500, 0, now)))?;
    let decision_order = [4000_u16, 4001, 4002];

    // When: only the post-decision order is presented to the mapper.
    let mut mapped_source_order = Vec::new();
    let mut mapped_sequence = Vec::new();
    for source_sequence in decision_order {
        let source = fixture
            .packets()
            .iter()
            .find(|packet| packet.sequence() == source_sequence)
            .ok_or("missing reordered packet")?;
        let mapped = rtp_mapper.map_accepted(accepted(1, source, now))?;
        mapped_source_order.push(source.sequence());
        mapped_sequence.push(*mapped.sequence_number());
    }

    // Then: mapper adds no queue and allocates only for accepted call order.
    assert_eq!(mapped_source_order, decision_order);
    assert_eq!(mapped_sequence, [500, 501, 502]);
    Ok(())
}

#[test]
fn mapper_compacts_source_loss_after_drop_decision() -> Result<(), Box<dyn std::error::Error>> {
    // Given: source sequence 3001 was already omitted before the mapper boundary.
    let corpus = load_corpus()?;
    let fixture = corpus
        .get(FixtureClass::Loss)
        .ok_or("missing loss fixture")?;
    let now = Instant::now();
    let mut rtp_mapper = mapper(96, generation(1, 1, GenerationSeed::new(900, 0, now)))?;

    // When: only the two retained source packets are mapped.
    let mapped = fixture
        .packets()
        .iter()
        .map(|source| rtp_mapper.map_accepted(accepted(1, source, now)))
        .collect::<Result<Vec<_>, _>>()?;

    // Then: no egress sequence number is reserved for the dropped source packet.
    let sequences = mapped
        .iter()
        .map(|packet| *packet.sequence_number())
        .collect::<Vec<_>>();
    assert_eq!(sequences, [900, 901]);
    Ok(())
}
