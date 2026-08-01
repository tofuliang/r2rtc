use std::sync::Arc;
use std::time::{Duration, Instant};

use r2rtc::limits::Generation;
use r2rtc::media::{
    AcceptedIngressPacket, DynamicPayloadType, GenerationConfig, GenerationSeed, IngressPacket,
    IngressRtpHeader, MappedPacket, RtpGenerationMapper,
};
use r2rtc::webrtc::{EgressFeedback, EgressOutput, NegotiatedEgressPeer};
use str0m::change::{SdpOffer, SdpPendingOffer};
use str0m::media::{Direction, MediaKind, Mid};
use str0m::rtp::Ssrc;
use str0m::{Event, Input, Rtc};

use super::rtc_pair::{self, LocalRtc};

#[derive(Debug)]
pub(crate) struct MappedPacketInput {
    pub(crate) payload_type: DynamicPayloadType,
    pub(crate) ssrc: Ssrc,
    pub(crate) payload: Arc<[u8]>,
    pub(crate) marker: bool,
    pub(crate) sequence: u16,
    pub(crate) timestamp: u32,
    pub(crate) wallclock: Instant,
}

#[derive(Debug)]
pub(crate) struct MappedPacketFactory {
    mapper: RtpGenerationMapper,
}

impl MappedPacketFactory {
    pub(crate) fn new(input: &MappedPacketInput) -> Self {
        Self {
            mapper: RtpGenerationMapper::new(
                input.payload_type,
                GenerationConfig::new(
                    Generation::new(1),
                    input.ssrc,
                    GenerationSeed::new(input.sequence, input.timestamp, input.wallclock),
                ),
            ),
        }
    }

    pub(crate) fn map(
        &mut self,
        input: MappedPacketInput,
    ) -> Result<MappedPacket, Box<dyn std::error::Error>> {
        let ingress = IngressPacket::new(
            IngressRtpHeader::new(
                125,
                u64::from(input.sequence),
                u64::from(input.timestamp),
                55,
                input.marker,
            ),
            input.payload,
            input.wallclock,
        );
        Ok(self
            .mapper
            .map_accepted(AcceptedIngressPacket::new(Generation::new(1), ingress))?)
    }
}

pub(crate) fn downstream_peer(
    now: Instant,
    codecs: &str0m::format::CodecConfig,
) -> Result<LocalRtc, Box<dyn std::error::Error>> {
    let mut builder = Rtc::builder().set_rtp_mode(true);
    *builder.codec_config() = codecs.clone();
    let mut peer = LocalRtc::new(builder.build(now), now);
    peer.add_candidate(rtc_pair::left_address())?;
    Ok(peer)
}

pub(crate) fn downstream_offer(
    downstream: &mut LocalRtc,
) -> Result<(SdpOffer, SdpPendingOffer, Mid), Box<dyn std::error::Error>> {
    let mut changes = downstream.rtc.sdp_api();
    let mid = changes.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = changes.apply().ok_or("offer missing")?;
    downstream.drain()?;
    Ok((offer, pending, mid))
}

pub(crate) fn mapped_packet(
    input: MappedPacketInput,
) -> Result<MappedPacket, Box<dyn std::error::Error>> {
    MappedPacketFactory::new(&input).map(input)
}

pub(crate) fn forward_output(
    downstream: &mut LocalRtc,
    egress: &NegotiatedEgressPeer,
    output: EgressOutput,
) -> Result<(), Box<dyn std::error::Error>> {
    for transmit in output.transmits {
        downstream.receive(egress.now(), &transmit)?;
    }
    Ok(())
}

pub(crate) fn connect(
    downstream: &mut LocalRtc,
    egress: &mut NegotiatedEgressPeer,
    start: Instant,
) -> Result<(), Box<dyn std::error::Error>> {
    let deadline = start
        .checked_add(Duration::from_secs(2))
        .ok_or("egress connection deadline overflow")?;
    while !(downstream.rtc.is_connected() && egress.is_connected()) {
        progress(downstream, egress)?;
        if downstream.now.max(egress.now()) > deadline {
            return Err("egress connection timed out".into());
        }
    }
    Ok(())
}

pub(crate) fn progress_until_rtp_count(
    downstream: &mut LocalRtc,
    egress: &mut NegotiatedEgressPeer,
    expected: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let deadline = downstream
        .now
        .max(egress.now())
        .checked_add(Duration::from_secs(2))
        .ok_or("RTP receive deadline overflow")?;
    while rtp_count(&downstream.events) < expected {
        progress(downstream, egress)?;
        if downstream.now.max(egress.now()) > deadline {
            return Err("RTP receive timed out".into());
        }
    }
    Ok(())
}

pub(crate) fn progress_until_feedback(
    downstream: &mut LocalRtc,
    egress: &mut NegotiatedEgressPeer,
) -> Result<EgressFeedback, Box<dyn std::error::Error>> {
    let deadline = downstream
        .now
        .max(egress.now())
        .checked_add(Duration::from_secs(2))
        .ok_or("feedback receive deadline overflow")?;
    loop {
        if let Some(feedback) = progress(downstream, egress)? {
            return Ok(feedback);
        }
        if downstream.now.max(egress.now()) > deadline {
            return Err("feedback receive timed out".into());
        }
    }
}

fn progress(
    downstream: &mut LocalRtc,
    egress: &mut NegotiatedEgressPeer,
) -> Result<Option<EgressFeedback>, Box<dyn std::error::Error>> {
    if let Some(transmit) = downstream.pop_outbound() {
        let contents = transmit.contents.to_vec();
        let output = egress.handle_input(Input::Receive(
            downstream.now,
            str0m::net::Receive {
                proto: transmit.proto,
                source: transmit.source,
                destination: transmit.destination,
                contents: contents.as_slice().try_into()?,
            },
        ))?;
        let feedback = output.feedback.first().copied();
        forward_output(downstream, egress, output)?;
        return Ok(feedback);
    }
    let output = egress.handle_input(Input::Timeout(egress.now()))?;
    let feedback = output.feedback.first().copied();
    forward_output(downstream, egress, output)?;
    downstream.timeout(downstream.now)?;
    Ok(feedback)
}

fn rtp_count(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, Event::RtpPacket(_)))
        .count()
}
