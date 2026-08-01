#![forbid(unsafe_code)]
#![doc = "Rejection contracts for send-only opaque RTP egress."]
#![allow(
    dead_code,
    missing_docs,
    unreachable_pub,
    reason = "integration-test support is shared with sibling peer contracts"
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use r2rtc::webrtc::EgressPeer;

#[path = "support/egress_peer.rs"]
pub mod egress_support;

/// Fixed CamApp H.264 payload semantics.
#[path = "support/h264_fixture.rs"]
pub mod h264_fixture;
#[path = "support/rtc_pair.rs"]
mod rtc_pair;

use egress_support::{MappedPacketInput, downstream_offer, downstream_peer, mapped_packet};

#[test]
fn egress_rejects_incompatible_h264_without_persistent_peer()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: downstream offers conflict with one upstream H.264 fmtp coordinate.
    rtc_pair::init_crypto();
    let upstream = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let now = Instant::now();
    let mut downstream = downstream_peer(now, codec.codec_config())?;
    let (offer, _pending, _mid) = downstream_offer(&mut downstream)?;
    let offer_sdp = offer.to_sdp_string();
    let incompatible = [
        offer_sdp.replace("packetization-mode=1", "packetization-mode=0"),
        offer_sdp.replace("profile-level-id=64001f", "profile-level-id=4d001f"),
        offer_sdp.replace(
            "profile-level-id=64001f",
            "profile-level-id=64001f;sprop-parameter-sets=AAAA,BBBB",
        ),
    ];

    // When: each incompatible offer is accepted.
    let started = Instant::now();
    for sdp in incompatible {
        let error = EgressPeer::new(now)
            .accept_offer(&sdp, std::slice::from_ref(&upstream))
            .err()
            .ok_or("incompatible offer must fail")?;
        assert!(matches!(
            error,
            r2rtc::webrtc::EgressError::IncompatibleH264
        ));
    }

    // Then: the typed error is returned and failed peers drop within the bound.
    assert!(started.elapsed() < Duration::from_secs(3));
    Ok(())
}

#[test]
fn egress_rejects_mapped_packet_with_wrong_payload_type() -> Result<(), Box<dyn std::error::Error>>
{
    // Given: a negotiated stream and a packet with its SSRC but another dynamic PT.
    rtc_pair::init_crypto();
    let upstream = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let now = Instant::now();
    let mut downstream = downstream_peer(now, codec.codec_config())?;
    let (offer, _pending, _mid) = downstream_offer(&mut downstream)?;
    let (mut egress, _answer, _output) = EgressPeer::new(now)
        .accept_offer(&offer.to_sdp_string(), std::slice::from_ref(&upstream))?;
    let packet = mapped_packet(MappedPacketInput {
        payload_type: r2rtc::media::DynamicPayloadType::new(97)?,
        ssrc: egress.ssrc(),
        payload: Arc::from([1_u8]),
        marker: false,
        sequence: 1,
        timestamp: 1,
        wallclock: now,
    })?;

    // When: the packet is submitted to the negotiated stream.
    let error = egress
        .write_rtp(&packet)
        .err()
        .ok_or("wrong PT must fail")?;

    // Then: a typed PT mismatch is returned before str0m accepts the packet.
    assert!(matches!(
        error,
        r2rtc::webrtc::EgressError::PayloadTypeMismatch { .. }
    ));
    Ok(())
}
