use std::sync::Arc;
use std::time::Instant;

use sdp_types::Session;
use str0m::change::{SdpAnswer, SdpOffer};
use str0m::media::{Mid, Pt};
use str0m::rtp::{RtpWrite, Ssrc};
use str0m::{Candidate, Input, Rtc};

use crate::media::{DynamicPayloadType, MappedPacket};
use crate::signaling::H264Payload;

use super::egress_codec::{
    K2_HIGH_3_1, ORCA_CONSTRAINED_HIGH_3_1, SelectedH264, answer_selects_only, select_h264,
};
use super::{DrainOutput, EgressError, EgressOutput, EgressRtpCoordinates, RtcDriver};

/// Unnegotiated, bounded send-only RTP-mode peer state.
#[derive(Debug)]
pub struct EgressPeer {
    start: Instant,
    candidates: Vec<Candidate>,
}

impl EgressPeer {
    /// Creates an egress negotiation owner without persistent identity state.
    #[must_use]
    pub const fn new(start: Instant) -> Self {
        Self {
            start,
            candidates: Vec::new(),
        }
    }

    /// Adds one local candidate to the bounded complete candidate set.
    pub fn add_local_candidate(&mut self, candidate: Candidate) -> Result<(), EgressError> {
        if self.candidates.len() == 16 {
            return Err(EgressError::CandidateLimit);
        }
        self.candidates.push(candidate);
        Ok(())
    }

    /// Selects one exact H.264 intersection and accepts the downstream offer.
    pub fn accept_offer(
        self,
        offer_sdp: &str,
        upstream: &[H264Payload],
    ) -> Result<(NegotiatedEgressPeer, SdpAnswer, EgressOutput), EgressError> {
        let observed_offer =
            SdpOffer::from_sdp_string(offer_sdp).map_err(|_error| EgressError::MalformedOffer)?;
        let parsed_offer =
            Session::parse(offer_sdp.as_bytes()).map_err(|_error| EgressError::MalformedOffer)?;
        let selected = select_h264(&observed_offer, &parsed_offer.medias, upstream)?;
        let SelectedH264 {
            mid,
            payload_type,
            codecs,
            constrained_high_compatibility,
        } = selected;
        let offer = if constrained_high_compatibility {
            let normalized = offer_sdp.replace(
                &format!("profile-level-id={ORCA_CONSTRAINED_HIGH_3_1:06x}"),
                &format!("profile-level-id={K2_HIGH_3_1:06x}"),
            );
            SdpOffer::from_sdp_string(&normalized).map_err(|_error| EgressError::MalformedOffer)?
        } else {
            observed_offer
        };
        let mut builder = Rtc::builder().set_rtp_mode(true);
        *builder.codec_config() = codecs;
        let mut driver = RtcDriver::new(builder.build(self.start));
        let mut combined = EgressOutput::empty(self.start);
        for candidate in self.candidates {
            driver.rtc.add_local_candidate(candidate);
            combined.append(EgressOutput::from_drain(driver.drain()?));
        }
        let answer = driver.rtc.sdp_api().accept_offer(offer);
        combined.append(EgressOutput::from_drain(driver.drain()?));
        let answer = answer?;
        let answer = if constrained_high_compatibility {
            let compatible = answer.to_sdp_string().replace(
                &format!("profile-level-id={K2_HIGH_3_1:06x}"),
                &format!("profile-level-id={ORCA_CONSTRAINED_HIGH_3_1:06x}"),
            );
            SdpAnswer::from_sdp_string(&compatible).map_err(|_error| EgressError::MalformedOffer)?
        } else {
            answer
        };
        if !answer_selects_only(&answer, mid, payload_type) {
            return Err(EgressError::IncompatibleH264);
        }
        let ssrc = {
            let mut direct = driver.rtc.direct_api();
            let stream = direct
                .stream_tx_by_mid(mid, None)
                .ok_or(EgressError::MissingSdpStream)?;
            stream.ssrc()
        };
        Ok((
            NegotiatedEgressPeer {
                driver,
                mid,
                payload_type,
                ssrc,
                now: combined.timeout,
            },
            answer,
            combined,
        ))
    }
}

/// Negotiated send-only peer backed by the SDP-created transmit stream.
#[derive(Debug)]
pub struct NegotiatedEgressPeer {
    driver: RtcDriver,
    mid: Mid,
    payload_type: DynamicPayloadType,
    ssrc: Ssrc,
    now: Instant,
}

impl NegotiatedEgressPeer {
    /// Returns the selected media identifier.
    #[must_use]
    pub const fn mid(&self) -> Mid {
        self.mid
    }

    /// Returns the selected downstream dynamic payload type.
    #[must_use]
    pub const fn payload_type(&self) -> DynamicPayloadType {
        self.payload_type
    }

    /// Returns the SDP-created synchronization source.
    #[must_use]
    pub const fn ssrc(&self) -> Ssrc {
        self.ssrc
    }

    /// Returns the next timeout instant from the last complete drain.
    #[must_use]
    pub const fn now(&self) -> Instant {
        self.now
    }

    /// Reports whether ICE, DTLS, and SRTP are connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.driver.is_connected()
    }

    /// Writes one mapped opaque RTP packet to the SDP-created MID stream.
    pub fn write_rtp(&mut self, packet: &MappedPacket) -> Result<EgressOutput, EgressError> {
        if packet.ssrc() != self.ssrc {
            return Err(EgressError::SsrcMismatch {
                expected: self.ssrc,
                observed: packet.ssrc(),
            });
        }
        if packet.payload_type() != self.payload_type {
            return Err(EgressError::PayloadTypeMismatch {
                expected: self.payload_type,
                observed: packet.payload_type(),
            });
        }
        let coordinates = EgressRtpCoordinates {
            payload_type: packet.payload_type(),
            sequence_number: packet.sequence_number(),
            timestamp: packet.timestamp(),
            wallclock: packet.wallclock(),
            marker: packet.marker(),
        };
        let mut direct = self.driver.rtc.direct_api();
        let stream = direct
            .stream_tx_by_mid(self.mid, None)
            .ok_or(EgressError::MissingSdpStream)?;
        stream.write_rtp(
            RtpWrite::new(
                Pt::new_with_value(packet.payload_type().value()),
                packet.sequence_number(),
                packet.timestamp(),
                packet.wallclock(),
                Arc::clone(packet.payload()),
            )
            .marker(packet.marker()),
        );
        let mut output = self.finish_drain()?;
        output.written_rtp.push(coordinates);
        Ok(output)
    }

    /// Handles one network or timeout input and fully drains the peer.
    pub fn handle_input(&mut self, input: Input<'_>) -> Result<EgressOutput, EgressError> {
        let output = self.driver.handle_input(input)?;
        Ok(self.finish(output))
    }

    fn finish_drain(&mut self) -> Result<EgressOutput, EgressError> {
        let output = self.driver.drain()?;
        Ok(self.finish(output))
    }

    fn finish(&mut self, output: DrainOutput) -> EgressOutput {
        self.now = output.timeout;
        EgressOutput::from_drain(output)
    }
}
