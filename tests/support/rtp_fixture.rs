#[path = "rtp_fixture/model.rs"]
#[doc = "Typed RTP fixture values."]
pub mod model;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

use model::PayloadType;
pub use model::{
    FixtureClass, FixtureCorpus, Marker, ObservedPacket, OracleMismatch, PacketComparison,
    PayloadHash, RtpFixture, RtpPacketFixture,
};

const FIXTURE_FILES: [&str; 12] = [
    "single_nalu.json",
    "stap_a.json",
    "fu_a_start.json",
    "fu_a_middle.json",
    "fu_a_end.json",
    "sequence_wrap.json",
    "timestamp_wrap.json",
    "loss.json",
    "reorder.json",
    "ssrc_change.json",
    "payload_type_mismatch.json",
    "opaque_non_decodable.json",
];

#[derive(Debug, Error)]
#[doc = "Errors produced while loading or validating RTP fixtures."]
#[non_exhaustive]
pub enum FixtureError {
    #[doc = "A fixture file could not be read."]
    #[error("failed to read RTP fixture {path}")]
    Read {
        #[doc = "The fixture path."]
        path: PathBuf,
        #[doc = "The filesystem error."]
        source: std::io::Error,
    },
    #[doc = "A fixture file did not contain valid JSON."]
    #[error("failed to parse RTP fixture {path}")]
    Json {
        #[doc = "The fixture path."]
        path: PathBuf,
        #[doc = "The JSON decoding error."]
        source: serde_json::Error,
    },
    #[doc = "A fixture did not contain any RTP packets."]
    #[error("fixture {name} has no RTP packets")]
    Empty {
        #[doc = "The fixture name."]
        name: String,
    },
    #[doc = "A packet payload was not valid hexadecimal."]
    #[error("fixture {name} packet {packet} has invalid payload hex")]
    PayloadHex {
        #[doc = "The fixture name."]
        name: String,
        #[doc = "The zero-based packet index."]
        packet: usize,
    },
    #[doc = "A packet hash was not a valid fixed-width hexadecimal value."]
    #[error("fixture {name} packet {packet} has invalid payload hash")]
    PayloadHash {
        #[doc = "The fixture name."]
        name: String,
        #[doc = "The zero-based packet index."]
        packet: usize,
    },
    #[doc = "A decoded packet payload did not match its declared hash."]
    #[error("fixture {name} packet {packet} payload hash mismatch")]
    HashMismatch {
        #[doc = "The fixture name."]
        name: String,
        #[doc = "The zero-based packet index."]
        packet: usize,
    },
    #[doc = "More than one fixture declared the same semantic class."]
    #[error("fixture class appears more than once: {class:?}")]
    DuplicateClass {
        #[doc = "The duplicated fixture class."]
        class: FixtureClass,
    },
}

#[derive(Debug, Deserialize)]
struct RawFixture {
    name: String,
    class: FixtureClass,
    sdp_payload_type: u8,
    packets: Vec<RawPacket>,
}

#[derive(Debug, Deserialize)]
struct RawPacket {
    payload_type: u8,
    sequence: u16,
    timestamp: u32,
    ssrc: u32,
    marker: bool,
    payload_hex: String,
    payload_hash: String,
}

#[doc = "Loads the complete deterministic RTP fixture corpus."]
pub fn load_corpus() -> Result<FixtureCorpus, FixtureError> {
    load_corpus_from(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"))
}

#[doc = "Parses and validates one RTP fixture document."]
pub fn parse_fixture(input: &[u8], path: &Path) -> Result<RtpFixture, FixtureError> {
    let raw: RawFixture = serde_json::from_slice(input).map_err(|source| FixtureError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    if raw.packets.is_empty() {
        return Err(FixtureError::Empty { name: raw.name });
    }
    let packets = raw
        .packets
        .into_iter()
        .enumerate()
        .map(|(packet, raw_packet)| parse_packet(&raw.name, packet, &raw_packet))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(RtpFixture {
        name: raw.name,
        class: raw.class,
        sdp_payload_type: PayloadType(raw.sdp_payload_type),
        packets,
    })
}

#[doc = "Compares observable payload and marker fields against a fixture packet."]
pub fn compare_payload_marker(
    expected: &RtpPacketFixture,
    observed: ObservedPacket<'_>,
) -> Result<PacketComparison, OracleMismatch> {
    if expected.payload != observed.payload {
        return Err(OracleMismatch::Payload {
            expected: expected.payload_hash,
            observed: payload_hash(observed.payload),
        });
    }
    if expected.marker != observed.marker {
        return Err(OracleMismatch::Marker {
            expected: expected.marker,
            observed: observed.marker,
        });
    }
    Ok(PacketComparison {
        payload_hash: expected.payload_hash,
        marker: expected.marker,
    })
}

fn load_corpus_from(directory: &Path) -> Result<FixtureCorpus, FixtureError> {
    let mut fixtures = BTreeMap::new();
    for file_name in FIXTURE_FILES {
        let path = directory.join(file_name);
        let input = fs::read(&path).map_err(|source| FixtureError::Read {
            path: path.clone(),
            source,
        })?;
        let fixture = parse_fixture(&input, &path)?;
        let class = fixture.class;
        if fixtures.insert(class, fixture).is_some() {
            return Err(FixtureError::DuplicateClass { class });
        }
    }
    Ok(FixtureCorpus(fixtures))
}

fn parse_packet(
    name: &str,
    packet: usize,
    raw: &RawPacket,
) -> Result<RtpPacketFixture, FixtureError> {
    let payload = decode_hex(&raw.payload_hex).ok_or_else(|| FixtureError::PayloadHex {
        name: name.to_owned(),
        packet,
    })?;
    let expected_hash = u64::from_str_radix(&raw.payload_hash, 16)
        .ok()
        .filter(|_| raw.payload_hash.len() == 16)
        .map(PayloadHash)
        .ok_or_else(|| FixtureError::PayloadHash {
            name: name.to_owned(),
            packet,
        })?;
    if payload_hash(&payload) != expected_hash {
        return Err(FixtureError::HashMismatch {
            name: name.to_owned(),
            packet,
        });
    }
    Ok(RtpPacketFixture {
        payload_type: PayloadType(raw.payload_type),
        sequence: raw.sequence,
        timestamp: raw.timestamp,
        ssrc: raw.ssrc,
        marker: Marker(raw.marker),
        payload,
        payload_hash: expected_hash,
    })
}

fn decode_hex(input: &str) -> Option<Vec<u8>> {
    if input.len() % 2 != 0 {
        return None;
    }
    input
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        })
        .collect()
}

fn payload_hash(payload: &[u8]) -> PayloadHash {
    let hash = payload
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    PayloadHash(hash)
}
