#![forbid(unsafe_code)]
#![doc = "Contracts for the send-only opaque RTP egress peer."]
#![allow(
    dead_code,
    missing_docs,
    unreachable_pub,
    reason = "integration-test support is shared with sibling peer contracts"
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use r2rtc::media::MappedPacket;
use r2rtc::webrtc::{EgressFeedback, EgressPeer, EgressRtpCoordinates};
use str0m::media::KeyframeRequestKind;
use str0m::{Candidate, Event};

#[path = "support/egress_peer.rs"]
pub mod egress_support;

#[path = "support/rtc_pair.rs"]
mod rtc_pair;

/// Fixed CamApp H.264 payload semantics.
#[path = "support/h264_fixture.rs"]
pub mod h264_fixture;
#[path = "support/rtp_fixture.rs"]
pub mod rtp_fixture;

use egress_support::{
    MappedPacketFactory, MappedPacketInput, connect, downstream_offer, downstream_peer,
    forward_output, progress_until_feedback, progress_until_rtp_count,
};
use rtp_fixture::{FixtureClass, load_corpus};

#[test]
fn egress_sends_mapped_opaque_rtp_over_real_dtls_srtp() -> Result<(), Box<dyn std::error::Error>> {
    // Given: a real recv-only downstream offer and matching upstream H.264 semantics.
    rtc_pair::init_crypto();
    let upstream = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let now = Instant::now();
    let mut downstream = downstream_peer(now, codec.codec_config())?;
    let (offer, pending, mid) = downstream_offer(&mut downstream)?;
    let mut egress = EgressPeer::new(now);
    egress.add_local_candidate(Candidate::host(rtc_pair::right_address(), "udp")?)?;
    let (mut egress, answer, output) =
        egress.accept_offer(&offer.to_sdp_string(), std::slice::from_ref(&upstream))?;
    downstream.rtc.sdp_api().accept_answer(pending, answer)?;
    downstream.drain()?;
    forward_output(&mut downstream, &egress, output)?;
    connect(&mut downstream, &mut egress, now)?;
    let corpus = load_corpus()?;
    let sequence_wrap = corpus
        .get(FixtureClass::SequenceWrap)
        .ok_or("missing sequence-wrap fixture")?;
    let fixtures = std::iter::once(sequence_wrap).chain(
        corpus
            .iter()
            .filter(|fixture| fixture.class() != FixtureClass::SequenceWrap),
    );
    let first_wrap_packet = sequence_wrap
        .packets()
        .first()
        .ok_or("empty sequence-wrap fixture")?;
    let first_input = MappedPacketInput {
        payload_type: egress.payload_type(),
        ssrc: egress.ssrc(),
        payload: Arc::from(first_wrap_packet.payload()),
        marker: first_wrap_packet.marker().value(),
        sequence: first_wrap_packet.sequence(),
        timestamp: first_wrap_packet.timestamp(),
        wallclock: now,
    };
    let mut packet_factory = MappedPacketFactory::new(&first_input);
    let mut received = 0_usize;

    // When: every opaque fixture packet is written with explicit mapped RTP coordinates.
    for fixture in fixtures {
        for source in fixture.packets() {
            let sequence = source.sequence();
            let wallclock = now + Duration::from_millis(u64::try_from(received)?);
            let payload = Arc::<[u8]>::from(source.payload());
            let mapped = packet_factory.map(MappedPacketInput {
                payload_type: egress.payload_type(),
                ssrc: egress.ssrc(),
                payload: Arc::clone(&payload),
                marker: source.marker().value(),
                sequence,
                timestamp: source.timestamp(),
                wallclock,
            })?;
            assert_eq!(mapped.timestamp(), source.timestamp());
            let output = egress.write_rtp(&mapped)?;
            assert_written_coordinates(&output.written_rtp, &mapped)?;
            forward_output(&mut downstream, &egress, output)?;
            received += 1;
            progress_until_rtp_count(&mut downstream, &mut egress, received).map_err(|error| {
                format!(
                    "fixture {} sequence {} failed to arrive: {error}",
                    fixture.name(),
                    sequence
                )
            })?;

            // Then: DTLS/SRTP terminates to byte-identical payload, marker, PT, sequence and time.
            let packet = downstream
                .events
                .iter()
                .filter_map(|event| match event {
                    Event::RtpPacket(packet) => Some(packet),
                    _ => None,
                })
                .nth(received - 1)
                .ok_or("missing received RTP")?;
            assert_eq!(&*packet.payload, &*payload);
            assert_eq!(packet.header.marker, source.marker().value());
            assert_eq!(*packet.header.payload_type, egress.payload_type().value());
            assert_eq!(packet.seq_no, mapped.sequence_number());
            let [byte0, byte1, byte2, byte3, _, _, _, _] = packet.time.numer().to_le_bytes();
            assert_eq!(
                u32::from_le_bytes([byte0, byte1, byte2, byte3]),
                source.timestamp()
            );
        }
    }
    assert_eq!(egress.mid(), mid);
    assert_eq!(
        received,
        corpus
            .iter()
            .map(|fixture| fixture.packets().len())
            .sum::<usize>()
    );
    Ok(())
}

#[test]
fn egress_accepts_orca_webkit_constrained_high_offer() -> Result<(), Box<dyn std::error::Error>> {
    // Given: K2 emits High 3.1 while OrcaSlicer WKWebView advertises Constrained High 3.1.
    rtc_pair::init_crypto();
    let upstream = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let now = Instant::now();
    let mut downstream = downstream_peer(now, codec.codec_config())?;
    let (offer, _pending, _mid) = downstream_offer(&mut downstream)?;
    let offer_sdp = offer
        .to_sdp_string()
        .replace("profile-level-id=64001f", "profile-level-id=640c1f");

    // When: the K2-specific compatibility path accepts the observed OrcaSlicer offer.
    let (_egress, answer, _output) =
        EgressPeer::new(now).accept_offer(&offer_sdp, std::slice::from_ref(&upstream))?;
    let answer_sdp = answer.to_sdp_string();

    // Then: signaling selects OrcaSlicer's packetization-mode=1 Constrained High payload.
    assert!(answer_sdp.contains("profile-level-id=640c1f"));
    assert!(answer_sdp.contains("packetization-mode=1"));
    Ok(())
}

fn assert_written_coordinates(
    written: &[EgressRtpCoordinates],
    mapped: &MappedPacket,
) -> Result<(), Box<dyn std::error::Error>> {
    let [written] = written else {
        return Err("expected exactly one written RTP coordinate".into());
    };
    assert_eq!(written.payload_type, mapped.payload_type());
    assert_eq!(written.sequence_number, mapped.sequence_number());
    assert_eq!(written.timestamp, mapped.timestamp());
    assert_eq!(written.wallclock, mapped.wallclock());
    assert_eq!(written.marker, mapped.marker());
    Ok(())
}

#[test]
fn egress_answer_has_one_sendonly_h264_without_rtx_or_nack()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: downstream offers the exact upstream H.264 packetization and profile.
    rtc_pair::init_crypto();
    let upstream = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let now = Instant::now();
    let mut downstream = downstream_peer(now, codec.codec_config())?;
    let (offer, _pending, _mid) = downstream_offer(&mut downstream)?;

    // When: stock RTP-mode egress answers the offer.
    let egress = EgressPeer::new(now);
    let (_egress, answer, _output) =
        egress.accept_offer(&offer.to_sdp_string(), std::slice::from_ref(&upstream))?;
    let sdp = answer.to_sdp_string();

    // Then: the answer exposes only send-only H.264 feedback without resend mechanics.
    assert!(sdp.contains("a=sendonly"));
    assert_eq!(sdp.matches(" H264/90000").count(), 1);
    assert!(!sdp.contains(" rtx/"));
    assert!(!sdp.contains("ssrc-group:FID"));
    assert!(!sdp.lines().any(|line| line.trim_end().ends_with(" nack")));
    assert!(sdp.contains("nack pli"));
    assert!(sdp.contains("ccm fir"));
    let (_second_peer, second_answer, _output) = EgressPeer::new(now)
        .accept_offer(&offer.to_sdp_string(), std::slice::from_ref(&upstream))?;
    let fingerprint = sdp
        .lines()
        .find(|line| line.starts_with("a=fingerprint:"))
        .ok_or("first fingerprint missing")?;
    let second_sdp = second_answer.to_sdp_string();
    let second_fingerprint = second_sdp
        .lines()
        .find(|line| line.starts_with("a=fingerprint:"))
        .ok_or("second fingerprint missing")?;
    assert_ne!(fingerprint, second_fingerprint);
    Ok(())
}

#[test]
fn egress_surfaces_downstream_pli_and_fir() -> Result<(), Box<dyn std::error::Error>> {
    // Given: connected egress generations with PLI and FIR negotiated.
    rtc_pair::init_crypto();
    let upstream = h264_fixture::payload();
    let codec = h264_fixture::codec();
    for (kind, expected) in [
        (KeyframeRequestKind::Pli, EgressFeedback::Pli),
        (KeyframeRequestKind::Fir, EgressFeedback::Fir),
    ] {
        let now = Instant::now();
        let mut downstream = downstream_peer(now, codec.codec_config())?;
        let (offer, pending, mid) = downstream_offer(&mut downstream)?;
        let mut egress = EgressPeer::new(now);
        egress.add_local_candidate(Candidate::host(rtc_pair::right_address(), "udp")?)?;
        let (mut egress, answer, output) =
            egress.accept_offer(&offer.to_sdp_string(), std::slice::from_ref(&upstream))?;
        downstream.rtc.sdp_api().accept_answer(pending, answer)?;
        downstream.drain()?;
        forward_output(&mut downstream, &egress, output)?;
        connect(&mut downstream, &mut egress, now)?;

        // When: downstream requests the negotiated keyframe feedback kind.
        downstream
            .rtc
            .direct_api()
            .stream_rx_by_mid(mid, None)
            .ok_or("missing downstream stream")?
            .request_keyframe(kind);
        downstream.drain()?;

        // Then: egress surfaces the matching typed semantic event.
        assert_eq!(
            progress_until_feedback(&mut downstream, &mut egress)?,
            expected
        );
    }
    Ok(())
}
