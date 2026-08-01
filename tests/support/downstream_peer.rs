use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use r2rtc::limits::Generation;
use r2rtc::media::{EgressFeedback, FeedbackEvent};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive, Transmit};
use str0m::rtp::Ssrc;
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

const STEP_TIMEOUT: Duration = Duration::from_millis(100);
const DEADLINE: Duration = Duration::from_secs(3);

#[derive(Debug)]
#[non_exhaustive]
/// Decrypted RTP coordinates observed by the real downstream consumer.
pub struct ObservedRtp {
    /// Opaque H.264 payload bytes.
    pub payload: Arc<[u8]>,
    /// RTP marker bit.
    pub marker: bool,
    /// Negotiated payload type.
    pub payload_type: u8,
    /// SDP-created sender SSRC.
    pub ssrc: Ssrc,
}

#[derive(Debug)]
/// Real UDP and stock-str0m downstream WebRTC consumer.
pub struct Consumer {
    rtc: Rtc,
    socket: UdpSocket,
    offer: String,
    pending_offer: Option<SdpPendingOffer>,
    mid: Mid,
    transmits: VecDeque<Transmit>,
    received_rtp: VecDeque<ObservedRtp>,
    timeout: Instant,
    negotiated_payload_type: Option<u8>,
    negotiated_ssrc: Option<Ssrc>,
}

impl Consumer {
    /// Creates a recv-only H.264 offer and binds a real UDP socket.
    pub async fn new(
        codecs: &str0m::format::CodecConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let now = Instant::now();
        let mut builder = Rtc::builder().set_rtp_mode(true);
        *builder.codec_config() = codecs.clone();
        let mut rtc = builder.build(now);
        rtc.add_local_candidate(Candidate::host(socket.local_addr()?, "udp")?);
        let mut changes = rtc.sdp_api();
        let mid = changes.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending_offer) = changes.apply().ok_or("downstream offer missing")?;
        let mut consumer = Self {
            rtc,
            socket,
            offer: offer.to_sdp_string(),
            pending_offer: Some(pending_offer),
            mid,
            transmits: VecDeque::new(),
            received_rtp: VecDeque::new(),
            timeout: now,
            negotiated_payload_type: None,
            negotiated_ssrc: None,
        };
        consumer.drain()?;
        Ok(consumer)
    }

    /// Returns the generated SDP offer.
    pub fn offer_sdp(&self) -> &str {
        &self.offer
    }

    /// Applies the downstream SDP answer.
    pub fn accept_answer(&mut self, answer: &str) -> Result<(), Box<dyn std::error::Error>> {
        let pending = self.pending_offer.take().ok_or("pending offer missing")?;
        let (payload_type, ssrc) = parse_media_identity(answer)?;
        self.negotiated_payload_type = Some(payload_type);
        self.negotiated_ssrc = Some(Ssrc::from(ssrc));
        self.rtc
            .sdp_api()
            .accept_answer(pending, SdpAnswer::from_sdp_string(answer)?)?;
        self.drain()?;
        Ok(())
    }

    /// Drives real ICE and DTLS until SRTP is connected.
    pub async fn connect(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let deadline = deadline()?;
        while !self.rtc.is_connected() {
            self.step().await?;
            if Instant::now() > deadline {
                return Err("consumer connection timed out".into());
            }
        }
        Ok(())
    }

    /// Sends a DTLS close notification to the downstream peer.
    pub async fn disconnect(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.rtc.close()?;
        self.drain()?;
        while let Some(transmit) = self.transmits.pop_front() {
            self.socket
                .send_to(&transmit.contents, transmit.destination)
                .await?;
        }
        Ok(())
    }

    /// Waits for one decrypted RTP packet.
    pub async fn receive_rtp(&mut self) -> Result<ObservedRtp, Box<dyn std::error::Error>> {
        let deadline = deadline()?;
        loop {
            if let Some(packet) = self.received_rtp.pop_front() {
                return Ok(packet);
            }
            self.step().await?;
            if Instant::now() > deadline {
                return Err("decrypted RTP timed out".into());
            }
        }
    }

    /// Emits one downstream semantic keyframe request.
    pub fn request_keyframe(&mut self, kind: KeyframeRequestKind) -> io::Result<()> {
        self.rtc
            .direct_api()
            .stream_rx_by_mid(self.mid, None)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "receive stream missing"))?
            .request_keyframe(kind);
        self.drain().map_err(io::Error::other)
    }

    /// Drives encrypted feedback until the adapter emits its semantic event.
    pub async fn drive_feedback(
        &mut self,
        feedback: &mut mpsc::Receiver<FeedbackEvent>,
    ) -> Result<EgressFeedback, Box<dyn std::error::Error>> {
        let deadline = deadline()?;
        loop {
            if let Ok(event) = feedback.try_recv() {
                return event_kind(event).map_err(Into::into);
            }
            self.step().await?;
            if Instant::now() > deadline {
                return Err("semantic feedback timed out".into());
            }
        }
    }

    /// Returns the negotiated H.264 payload type.
    pub fn negotiated_payload_type(&self) -> io::Result<u8> {
        self.negotiated_payload_type
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "payload missing"))
    }

    /// Returns the SDP-created egress SSRC.
    pub fn negotiated_ssrc(&self) -> io::Result<Ssrc> {
        self.negotiated_ssrc
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "SSRC missing"))
    }

    async fn step(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(transmit) = self.transmits.pop_front() {
            self.socket
                .send_to(&transmit.contents, transmit.destination)
                .await?;
            return Ok(());
        }
        let mut buffer = [0_u8; 2_048];
        match tokio::time::timeout(STEP_TIMEOUT, self.socket.recv_from(&mut buffer)).await {
            Ok(Ok((size, source))) => {
                let receive = Receive::new(
                    Protocol::Udp,
                    source,
                    self.socket.local_addr()?,
                    buffer.get(..size).ok_or("UDP size overflow")?,
                )?;
                self.rtc
                    .handle_input(Input::Receive(Instant::now(), receive))?;
            }
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => self
                .rtc
                .handle_input(Input::Timeout(self.timeout.max(Instant::now())))?,
        }
        self.drain()?;
        Ok(())
    }

    fn drain(&mut self) -> Result<(), str0m::RtcError> {
        loop {
            match self.rtc.poll_output()? {
                Output::Transmit(transmit) => self.transmits.push_back(transmit),
                Output::Event(Event::RtpPacket(packet)) => {
                    self.received_rtp.push_back(ObservedRtp {
                        payload: packet.payload,
                        marker: packet.header.marker,
                        payload_type: *packet.header.payload_type,
                        ssrc: packet.header.ssrc,
                    });
                }
                Output::Event(_) => {}
                Output::Timeout(timeout) => {
                    self.timeout = timeout;
                    return Ok(());
                }
            }
        }
    }
}

fn deadline() -> Result<Instant, io::Error> {
    Instant::now()
        .checked_add(DEADLINE)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "deadline overflow"))
}

fn event_kind(event: FeedbackEvent) -> Result<EgressFeedback, io::Error> {
    let mut coalescer = r2rtc::media::FeedbackCoalescer::new(Generation::new(18));
    coalescer.record(event).map_err(io::Error::other)?;
    coalescer
        .take_due(Instant::now())
        .map(r2rtc::media::UpstreamKeyframeRequest::kind)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "feedback not due"))
}

fn parse_media_identity(answer: &str) -> io::Result<(u8, u32)> {
    let payload_type = answer
        .lines()
        .find_map(|line| line.strip_prefix("m=video "))
        .and_then(|line| line.split_ascii_whitespace().nth(2))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "answer payload missing"))?
        .parse()
        .map_err(io::Error::other)?;
    let ssrc = answer
        .lines()
        .find_map(|line| line.strip_prefix("a=ssrc:"))
        .and_then(|line| line.split_ascii_whitespace().next())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "answer SSRC missing"))?
        .parse()
        .map_err(io::Error::other)?;
    Ok((payload_type, ssrc))
}
