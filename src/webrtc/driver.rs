use std::time::Instant;

use str0m::media::KeyframeRequest;
use str0m::net::Transmit;
use str0m::{Event, Input, Output, Rtc, RtcError};

use crate::media::{IngressPacket, IngressRtpHeader};

/// Outputs collected by draining an RTC through its next timeout.
#[derive(Debug)]
#[non_exhaustive]
pub struct DrainOutput {
    /// Network datagrams that must be transmitted by the caller.
    pub transmits: Vec<Transmit>,
    /// Authenticated ingress RTP packets.
    pub packets: Vec<IngressPacket>,
    /// Next instant at which the caller must provide `Input::Timeout`.
    pub timeout: Instant,
    pub(super) keyframe_requests: Vec<KeyframeRequest>,
}

/// Single-owner Sans-I/O driver that enforces complete output draining.
#[derive(Debug)]
pub struct RtcDriver {
    pub(super) rtc: Rtc,
    closed: bool,
}

impl RtcDriver {
    pub(super) const fn new(rtc: Rtc) -> Self {
        Self { rtc, closed: false }
    }

    pub(super) fn is_connected(&self) -> bool {
        !self.closed && self.rtc.is_connected()
    }

    /// Handles one network or timeout input and drains all resulting output.
    pub fn handle_input(&mut self, input: Input<'_>) -> Result<DrainOutput, RtcError> {
        self.rtc.handle_input(input)?;
        self.drain()
    }

    pub(super) fn drain(&mut self) -> Result<DrainOutput, RtcError> {
        let mut transmits = Vec::new();
        let mut packets = Vec::new();
        let mut keyframe_requests = Vec::new();
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(timeout) => {
                    return Ok(DrainOutput {
                        transmits,
                        packets,
                        timeout,
                        keyframe_requests,
                    });
                }
                Output::Transmit(transmit) => transmits.push(transmit),
                Output::Event(Event::RtpPacket(packet)) => packets.push(IngressPacket::new(
                    IngressRtpHeader::new(
                        *packet.header.payload_type,
                        *packet.seq_no,
                        packet.time.numer(),
                        *packet.header.ssrc,
                        packet.header.marker,
                    ),
                    packet.payload,
                    packet.timestamp,
                )),
                Output::Event(Event::KeyframeRequest(request)) => {
                    keyframe_requests.push(request);
                }
                Output::Event(Event::Closed) => self.closed = true,
                Output::Event(_) => {}
            }
        }
    }
}
