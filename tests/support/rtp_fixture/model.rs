use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use thiserror::Error;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
#[doc = "Semantic packet or stream behavior represented by a fixture."]
#[non_exhaustive]
pub enum FixtureClass {
    #[doc = "A single H.264 NAL unit."]
    SingleNalu,
    #[doc = "An H.264 STAP-A aggregation packet."]
    StapA,
    #[doc = "The first packet of an H.264 FU-A sequence."]
    FuAStart,
    #[doc = "A middle packet of an H.264 FU-A sequence."]
    FuAMiddle,
    #[doc = "The final packet of an H.264 FU-A sequence."]
    FuAEnd,
    #[doc = "An RTP sequence-number wrap."]
    SequenceWrap,
    #[doc = "An RTP timestamp wrap."]
    TimestampWrap,
    #[doc = "A sequence containing packet loss."]
    Loss,
    #[doc = "A sequence containing packet reordering."]
    Reorder,
    #[doc = "A stream source identifier change."]
    SsrcChange,
    #[doc = "A packet whose payload type conflicts with SDP."]
    PayloadTypeMismatch,
    #[doc = "Opaque payload bytes that are intentionally not decodable."]
    OpaqueNonDecodable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc = "An RTP payload-type number from a fixture."]
pub struct PayloadType(pub(super) u8);

impl PayloadType {
    #[doc = "Returns the numeric payload type."]
    pub const fn value(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc = "The RTP marker-bit value expected by a fixture."]
pub struct Marker(pub(super) bool);

impl Marker {
    #[doc = "Creates a marker value from its wire representation."]
    pub const fn new(value: bool) -> Self {
        Self(value)
    }

    #[doc = "Returns the marker bit."]
    pub const fn value(self) -> bool {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc = "The deterministic hash of an RTP payload."]
pub struct PayloadHash(pub(super) u64);

impl PayloadHash {
    #[doc = "Returns the numeric payload hash."]
    pub const fn value(self) -> u64 {
        self.0
    }
}

impl fmt::Display for PayloadHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:016x}", self.0)
    }
}

#[derive(Debug, Eq, PartialEq)]
#[doc = "One validated RTP packet fixture."]
pub struct RtpPacketFixture {
    pub(super) payload_type: PayloadType,
    pub(super) sequence: u16,
    pub(super) timestamp: u32,
    pub(super) ssrc: u32,
    pub(super) marker: Marker,
    pub(super) payload: Vec<u8>,
    pub(super) payload_hash: PayloadHash,
}

impl RtpPacketFixture {
    #[doc = "Returns the packet payload type."]
    pub const fn payload_type(&self) -> PayloadType {
        self.payload_type
    }

    #[doc = "Returns the packet sequence number."]
    pub const fn sequence(&self) -> u16 {
        self.sequence
    }

    #[doc = "Returns the packet RTP timestamp."]
    pub const fn timestamp(&self) -> u32 {
        self.timestamp
    }

    #[doc = "Returns the packet synchronization source."]
    pub const fn ssrc(&self) -> u32 {
        self.ssrc
    }

    #[doc = "Returns the packet marker bit."]
    pub const fn marker(&self) -> Marker {
        self.marker
    }

    #[doc = "Returns the packet payload bytes."]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    #[doc = "Returns the declared payload hash."]
    pub const fn payload_hash(&self) -> PayloadHash {
        self.payload_hash
    }
}

#[derive(Debug, Eq, PartialEq)]
#[doc = "A named sequence of RTP packet fixtures."]
pub struct RtpFixture {
    pub(super) name: String,
    pub(super) class: FixtureClass,
    pub(super) sdp_payload_type: PayloadType,
    pub(super) packets: Vec<RtpPacketFixture>,
}

impl RtpFixture {
    #[doc = "Returns the fixture name."]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[doc = "Returns the fixture semantic class."]
    pub const fn class(&self) -> FixtureClass {
        self.class
    }

    #[doc = "Returns the payload type declared by fixture SDP metadata."]
    pub const fn sdp_payload_type(&self) -> PayloadType {
        self.sdp_payload_type
    }

    #[doc = "Returns the ordered fixture packets."]
    pub fn packets(&self) -> &[RtpPacketFixture] {
        &self.packets
    }
}

#[derive(Debug)]
#[doc = "The complete fixture corpus indexed by semantic class."]
pub struct FixtureCorpus(pub(super) BTreeMap<FixtureClass, RtpFixture>);

impl FixtureCorpus {
    #[doc = "Returns the fixture for a semantic class."]
    pub fn get(&self, class: FixtureClass) -> Option<&RtpFixture> {
        self.0.get(&class)
    }

    #[doc = "Iterates over fixtures in deterministic class order."]
    pub fn iter(&self) -> impl Iterator<Item = &RtpFixture> {
        self.0.values()
    }

    #[doc = "Returns the number of fixtures in the corpus."]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[doc = "Returns whether the corpus contains no fixtures."]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Clone, Copy, Debug)]
#[doc = "Observable packet fields accepted by the fixture oracle."]
pub struct ObservedPacket<'a> {
    pub(super) payload: &'a [u8],
    pub(super) marker: Marker,
}

impl<'a> ObservedPacket<'a> {
    #[doc = "Creates an observed packet view."]
    pub const fn new(payload: &'a [u8], marker: Marker) -> Self {
        Self { payload, marker }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc = "The matching payload and marker values returned by the oracle."]
pub struct PacketComparison {
    pub(super) payload_hash: PayloadHash,
    pub(super) marker: Marker,
}

impl PacketComparison {
    #[doc = "Returns the matched payload hash."]
    pub const fn payload_hash(self) -> PayloadHash {
        self.payload_hash
    }

    #[doc = "Returns the matched marker bit."]
    pub const fn marker(self) -> Marker {
        self.marker
    }
}

#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
#[doc = "A mismatch between a fixture packet and an observed packet."]
#[non_exhaustive]
pub enum OracleMismatch {
    #[doc = "The observed payload hash differs from the fixture hash."]
    #[error("RTP payload differs: expected {expected}, observed {observed}")]
    Payload {
        #[doc = "The fixture payload hash."]
        expected: PayloadHash,
        #[doc = "The observed payload hash."]
        observed: PayloadHash,
    },
    #[doc = "The observed marker bit differs from the fixture marker."]
    #[error("RTP marker differs: expected {expected:?}, observed {observed:?}")]
    Marker {
        #[doc = "The fixture marker bit."]
        expected: Marker,
        #[doc = "The observed marker bit."]
        observed: Marker,
    },
}
