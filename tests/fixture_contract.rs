#![forbid(unsafe_code)]
#![doc = "Contract tests for deterministic RTP fixtures."]

#[path = "support/rtp_fixture.rs"]
#[doc = "Typed RTP fixture test support."]
pub mod rtp_fixture;

use std::error::Error;
use std::path::Path;

use rtp_fixture::{
    FixtureClass, FixtureCorpus, FixtureError, Marker, ObservedPacket, OracleMismatch, RtpFixture,
    compare_payload_marker, load_corpus, parse_fixture,
};

const REQUIRED_FIXTURES: [(FixtureClass, &str); 12] = [
    (FixtureClass::SingleNalu, "single_nalu"),
    (FixtureClass::StapA, "stap_a"),
    (FixtureClass::FuAStart, "fu_a_start"),
    (FixtureClass::FuAMiddle, "fu_a_middle"),
    (FixtureClass::FuAEnd, "fu_a_end"),
    (FixtureClass::SequenceWrap, "sequence_wrap"),
    (FixtureClass::TimestampWrap, "timestamp_wrap"),
    (FixtureClass::Loss, "loss"),
    (FixtureClass::Reorder, "reorder"),
    (FixtureClass::SsrcChange, "ssrc_change"),
    (FixtureClass::PayloadTypeMismatch, "payload_type_mismatch"),
    (FixtureClass::OpaqueNonDecodable, "opaque_non_decodable"),
];

const PAYLOAD_HASHES: [u64; 22] = [
    0xb581_d36e_7b5b_661d,
    0xf5eb_a892_1dba_4a40,
    0x38fc_a533_a1e7_d7d6,
    0xe67d_9f31_2fd0_b593,
    0x105a_3c32_6960_f6f0,
    0x089b_e307_b544_f397,
    0x089b_e407_b544_f54a,
    0x089b_e507_b544_f6fd,
    0x089b_de07_b544_eb18,
    0x089b_f207_b545_0d14,
    0x089b_f307_b545_0ec7,
    0x089b_f407_b545_107a,
    0x089b_f507_b545_122d,
    0x089c_0207_b545_2844,
    0x089c_0407_b545_2baa,
    0x089c_1207_b545_4374,
    0x089c_1407_b545_46da,
    0x089c_1307_b545_4527,
    0x089c_2207_b545_5ea4,
    0x089c_2307_b545_6057,
    0x089c_3207_b545_79d4,
    0x07ea_4ed9_1ce7_933b,
];

#[test]
fn corpus_covers_every_required_fixture_class() -> Result<(), Box<dyn Error>> {
    // Given: the exact required fixture class and name set.
    let expected = REQUIRED_FIXTURES;

    // When: the checked-in typed corpus is loaded.
    let corpus = load_corpus()?;
    let actual = corpus
        .iter()
        .map(|fixture| (fixture.class(), fixture.name()))
        .collect::<Vec<_>>();

    // Then: every required class is present exactly once.
    assert_eq!(actual, expected);
    assert_eq!(corpus.len(), expected.len());
    Ok(())
}

#[test]
fn payload_hashes_are_stable() -> Result<(), Box<dyn Error>> {
    // Given: the fixed FNV-1a payload hash contract.
    let expected = PAYLOAD_HASHES;

    // When: every packet hash is read in deterministic corpus order.
    let corpus = load_corpus()?;
    let actual = corpus
        .iter()
        .flat_map(RtpFixture::packets)
        .map(|packet| packet.payload_hash().value())
        .collect::<Vec<_>>();

    // Then: all payload hashes match the fixed contract.
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn rtp_edge_metadata_matches_the_contract() -> Result<(), Box<dyn Error>> {
    // Given: the loaded corpus containing every named RTP edge class.
    let corpus = load_corpus()?;

    // When: edge metadata is projected without decoding payloads.
    let sequences = packet_values(fixture(&corpus, FixtureClass::SequenceWrap)?, |packet| {
        u64::from(packet.sequence())
    });
    let timestamps = packet_values(fixture(&corpus, FixtureClass::TimestampWrap)?, |packet| {
        u64::from(packet.timestamp())
    });
    let loss = packet_values(fixture(&corpus, FixtureClass::Loss)?, |packet| {
        u64::from(packet.sequence())
    });
    let reorder = packet_values(fixture(&corpus, FixtureClass::Reorder)?, |packet| {
        u64::from(packet.sequence())
    });
    let ssrcs = packet_values(fixture(&corpus, FixtureClass::SsrcChange)?, |packet| {
        u64::from(packet.ssrc())
    });
    let mismatch = fixture(&corpus, FixtureClass::PayloadTypeMismatch)?;

    // Then: wrap, loss, reorder, SSRC change, and PT mismatch remain exact.
    assert_eq!(sequences, [65_534, 65_535, 0, 1]);
    assert_eq!(timestamps, [4_294_967_294, 4_294_967_295, 0, 1]);
    assert_eq!(loss, [3000, 3002]);
    assert_eq!(reorder, [4000, 4002, 4001]);
    assert_eq!(ssrcs, [0x1111_1111, 0x2222_2222]);
    assert_eq!(mismatch.sdp_payload_type().value(), 96);
    assert_eq!(
        mismatch
            .packets()
            .first()
            .ok_or("missing PT packet")?
            .payload_type()
            .value(),
        125
    );
    assert!(
        fixture(&corpus, FixtureClass::SingleNalu)?
            .packets()
            .first()
            .ok_or("missing NALU packet")?
            .marker()
            .value()
    );
    assert!(
        !fixture(&corpus, FixtureClass::FuAStart)?
            .packets()
            .first()
            .ok_or("missing FU-A start")?
            .marker()
            .value()
    );
    assert!(
        !fixture(&corpus, FixtureClass::FuAMiddle)?
            .packets()
            .first()
            .ok_or("missing FU-A middle")?
            .marker()
            .value()
    );
    assert!(
        fixture(&corpus, FixtureClass::FuAEnd)?
            .packets()
            .first()
            .ok_or("missing FU-A end")?
            .marker()
            .value()
    );
    Ok(())
}

#[test]
fn opaque_payload_is_accepted_without_decoding() -> Result<(), Box<dyn Error>> {
    // Given: an intentionally non-decodable opaque RTP payload fixture.
    let corpus = load_corpus()?;
    let fixture = fixture(&corpus, FixtureClass::OpaqueNonDecodable)?;
    let packet = fixture.packets().first().ok_or("missing opaque packet")?;
    let observed = ObservedPacket::new(packet.payload(), packet.marker());

    // When: the payload and marker oracle compares the observed packet.
    let comparison = compare_payload_marker(packet, observed)?;

    // Then: the opaque bytes and marker are accepted as exact encoded data.
    assert_eq!(comparison.payload_hash(), packet.payload_hash());
    assert_eq!(comparison.marker(), packet.marker());
    Ok(())
}

#[test]
fn oracle_rejects_changed_payload() -> Result<(), Box<dyn Error>> {
    // Given: a valid single-NALU fixture and different observed payload bytes.
    let corpus = load_corpus()?;
    let packet = fixture(&corpus, FixtureClass::SingleNalu)?
        .packets()
        .first()
        .ok_or("missing packet")?;
    let observed = ObservedPacket::new(b"\x65\x88\x84\x21\xa1", packet.marker());

    // When: the oracle compares the changed payload.
    let result = compare_payload_marker(packet, observed);

    // Then: the comparison returns the typed payload mismatch.
    assert!(matches!(result, Err(OracleMismatch::Payload { .. })));
    Ok(())
}

#[test]
fn oracle_rejects_changed_marker() -> Result<(), Box<dyn Error>> {
    // Given: a valid single-NALU fixture and an inverted observed marker.
    let corpus = load_corpus()?;
    let packet = fixture(&corpus, FixtureClass::SingleNalu)?
        .packets()
        .first()
        .ok_or("missing packet")?;
    let observed = ObservedPacket::new(packet.payload(), Marker::new(!packet.marker().value()));

    // When: the oracle compares the changed marker.
    let result = compare_payload_marker(packet, observed);

    // Then: the comparison returns the typed marker mismatch.
    assert!(matches!(result, Err(OracleMismatch::Marker { .. })));
    Ok(())
}

#[test]
fn parser_rejects_malformed_fixture() {
    // Given: malformed fixture JSON.
    let input = br"{";

    // When: the fixture boundary parses it.
    let result = parse_fixture(input, Path::new("malformed.json"));

    // Then: parsing returns the typed JSON error.
    assert!(matches!(result, Err(FixtureError::Json { .. })));
}

#[test]
fn parser_rejects_truncated_payload_hex() {
    // Given: a fixture with an odd-length payload hex value.
    let input = fixture_json("0", "0000000000000000");

    // When: the fixture boundary parses it.
    let result = parse_fixture(input.as_bytes(), Path::new("truncated.json"));

    // Then: parsing returns the typed payload-hex error.
    assert!(matches!(result, Err(FixtureError::PayloadHex { .. })));
}

#[test]
fn parser_rejects_stale_payload_hash() {
    // Given: a fixture whose expected payload hash is stale.
    let input = fixture_json("00", "0000000000000000");

    // When: the fixture boundary validates its payload hash.
    let result = parse_fixture(input.as_bytes(), Path::new("stale-hash.json"));

    // Then: parsing returns the typed hash-mismatch error.
    assert!(matches!(result, Err(FixtureError::HashMismatch { .. })));
}

#[test]
fn corpus_iteration_order_is_repeatable() -> Result<(), Box<dyn Error>> {
    // Given: two independent loads of the checked-in fixture corpus.
    let first = load_corpus()?;
    let second = load_corpus()?;

    // When: their typed class order is collected.
    let first_order = first.iter().map(RtpFixture::class).collect::<Vec<_>>();
    let second_order = second.iter().map(RtpFixture::class).collect::<Vec<_>>();

    // Then: deterministic BTreeMap ordering produces identical sequences.
    assert_eq!(first_order, second_order);
    Ok(())
}

fn fixture(corpus: &FixtureCorpus, class: FixtureClass) -> Result<&RtpFixture, &'static str> {
    corpus.get(class).ok_or("missing fixture class")
}

fn packet_values(
    fixture: &RtpFixture,
    value: impl Fn(&rtp_fixture::RtpPacketFixture) -> u64,
) -> Vec<u64> {
    fixture.packets().iter().map(value).collect()
}

fn fixture_json(payload_hex: &str, payload_hash: &str) -> String {
    format!(
        r#"{{"name":"probe","class":"single_nalu","sdp_payload_type":96,"packets":[{{"payload_type":96,"sequence":1,"timestamp":1,"ssrc":1,"marker":true,"payload_hex":"{payload_hex}","payload_hash":"{payload_hash}"}}]}}"#,
    )
}
