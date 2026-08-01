use std::time::Instant;

use str0m::RtcError;
use str0m::media::KeyframeRequestKind;
use str0m::net::Transmit;
use str0m::rtp::{SeqNo, Ssrc};
use thiserror::Error;

pub use crate::media::EgressFeedback;
use crate::media::PayloadTypeError;

use super::DrainOutput;

/// RTP coordinates submitted to the negotiated str0m transmit stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct EgressRtpCoordinates {
    /// Negotiated downstream payload type.
    pub payload_type: crate::media::DynamicPayloadType,
    /// Application-owned extended sequence number.
    pub sequence_number: SeqNo,
    /// RTP timestamp modulo 2^32.
    pub timestamp: u32,
    /// Sender wallclock paired with the RTP timestamp.
    pub wallclock: Instant,
    /// RTP marker bit.
    pub marker: bool,
}

/// Outputs produced by one fully drained egress operation.
#[derive(Debug)]
#[non_exhaustive]
pub struct EgressOutput {
    /// Network datagrams that the owner must transmit.
    pub transmits: Vec<Transmit>,
    /// Downstream keyframe requests surfaced during the drain.
    pub feedback: Vec<EgressFeedback>,
    /// RTP coordinates accepted by the transmit stream during this operation.
    pub written_rtp: Vec<EgressRtpCoordinates>,
    /// Next instant at which the owner must provide a timeout input.
    pub timeout: Instant,
}

impl EgressOutput {
    pub(super) const fn empty(timeout: Instant) -> Self {
        Self {
            transmits: Vec::new(),
            feedback: Vec::new(),
            written_rtp: Vec::new(),
            timeout,
        }
    }

    pub(super) fn append(&mut self, mut output: Self) {
        self.transmits.append(&mut output.transmits);
        self.feedback.append(&mut output.feedback);
        self.written_rtp.append(&mut output.written_rtp);
        self.timeout = output.timeout;
    }

    pub(super) fn from_drain(output: DrainOutput) -> Self {
        let feedback = output
            .keyframe_requests
            .into_iter()
            .map(|request| match request.kind {
                KeyframeRequestKind::Pli => EgressFeedback::Pli,
                KeyframeRequestKind::Fir => EgressFeedback::Fir,
            })
            .collect();
        Self {
            transmits: output.transmits,
            feedback,
            written_rtp: Vec::new(),
            timeout: output.timeout,
        }
    }
}

/// Typed failures from downstream negotiation and opaque RTP egress.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum EgressError {
    /// No exact packetization/profile intersection was offered.
    #[error("no exact downstream H.264 intersection exists")]
    IncompatibleH264,
    /// The remote offer could not be parsed structurally.
    #[error("downstream SDP offer is malformed")]
    MalformedOffer,
    /// More local candidates were supplied than the bounded peer accepts.
    #[error("too many local ICE candidates")]
    CandidateLimit,
    /// str0m did not create the transmit stream declared by SDP.
    #[error("negotiated SDP did not declare the selected transmit stream")]
    MissingSdpStream,
    /// A mapped packet belongs to a different egress generation.
    #[error("mapped SSRC {observed} does not match SDP-created SSRC {expected}")]
    SsrcMismatch {
        /// SDP-created stream SSRC.
        expected: Ssrc,
        /// SSRC carried by the mapped packet.
        observed: Ssrc,
    },
    /// A mapped packet carries a payload type other than the negotiated type.
    #[error("mapped payload type {observed:?} does not match negotiated payload type {expected:?}")]
    PayloadTypeMismatch {
        /// Negotiated payload type.
        expected: crate::media::DynamicPayloadType,
        /// Payload type carried by the mapped packet.
        observed: crate::media::DynamicPayloadType,
    },
    /// The selected downstream payload type is not dynamic.
    #[error("downstream RTP payload type is invalid")]
    PayloadType(#[from] PayloadTypeError),
    /// str0m rejected an egress operation.
    #[error("egress RTC operation failed")]
    Rtc(#[from] RtcError),
}
