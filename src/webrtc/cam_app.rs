use std::collections::VecDeque;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;

use crate::limits::{Bytes, NO_MEDIA_TIMEOUT, PacketCount};
use crate::media::{IngressPacket, IngressRtpHeader};
use crate::metrics::Metrics;
use crate::session::{OperationContext, SessionFailure};
use crate::signaling::H264Payload;

use super::{EncodedPacketSource, IngressControls, PacketFuture};

const DEFAULT_SOCKET: &str = "/tmp/delivery_socket100";
const DEFAULT_STATION_ID: u16 = 60_000;
const DEFAULT_TOPIC: u32 = 10_000;
const REGISTER_STATION: u32 = 0x0001_0000;
const ADD_TOPICS: u32 = 0x0001_0001;
const HEADER_BYTES: usize = 8;
const MAX_DELIVERY_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;
const RTP_PAYLOAD_TYPE: u8 = 96;
const RTP_CLOCK_RATE: u32 = 90_000;
const RTP_TIMESTAMP_STEP: u64 = 6_000;
const RTP_PAYLOAD_LIMIT: usize = 1_200;
const FU_A_HEADER_BYTES: usize = 2;
const FU_A_TYPE: u8 = 28;
const NAL_TYPE_MASK: u8 = 0x1f;
const NAL_NRI_MASK: u8 = 0xe0;
const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;
const SOURCE_SSRC: u32 = 0x5232_5254;
const MAX_STATION_ID: u64 = 65_535;
#[derive(Debug)]
struct PacketizedPayload {
    payload: Arc<[u8]>,
    marker: bool,
}

/// Configuration for the camera application's local H.264 publisher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CamAppIngressConfig {
    socket: PathBuf,
    station_id: u16,
    topic: u32,
}

impl CamAppIngressConfig {
    /// Creates a local `cam_app` subscription using the fixed 720p15 media contract.
    pub fn new(
        socket: impl Into<PathBuf>,
        station_id: u16,
        topic: u32,
    ) -> Result<Self, CamAppIngressConfigError> {
        let socket = socket.into();
        if !socket.is_absolute() {
            return Err(CamAppIngressConfigError::AbsoluteSocketRequired);
        }
        if station_id == 0 {
            return Err(CamAppIngressConfigError::StationIdZero);
        }
        if topic == 0 {
            return Err(CamAppIngressConfigError::TopicZero);
        }
        Ok(Self {
            socket,
            station_id,
            topic,
        })
    }

    /// Returns the Unix-domain publisher socket.
    #[must_use]
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Returns this subscriber's libdelivery station identity.
    #[must_use]
    pub const fn station_id(&self) -> u16 {
        self.station_id
    }

    /// Returns the libdelivery H.264 topic.
    #[must_use]
    pub const fn topic(&self) -> u32 {
        self.topic
    }
}

impl Default for CamAppIngressConfig {
    fn default() -> Self {
        Self {
            socket: PathBuf::from(DEFAULT_SOCKET),
            station_id: DEFAULT_STATION_ID,
            topic: DEFAULT_TOPIC,
        }
    }
}

/// Invalid `cam_app` subscription configuration.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CamAppIngressConfigError {
    /// The publisher is exposed through an absolute local path.
    #[error("cam_app socket path must be absolute")]
    AbsoluteSocketRequired,
    /// Zero is reserved and cannot identify a subscriber station.
    #[error("cam_app station id must be nonzero")]
    StationIdZero,
    /// Zero is a libdelivery system channel rather than a media topic.
    #[error("cam_app topic must be nonzero")]
    TopicZero,
}

/// Failures from reading and packetizing one `cam_app` stream generation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CamAppIngressError {
    /// Viewer or supervisor cancellation won the operation race.
    #[error("cam_app ingress was cancelled")]
    Cancelled,
    /// The local publisher socket or libdelivery stream failed.
    #[error("cam_app ingress transport failed")]
    Transport(#[from] std::io::Error),
    /// The connected publisher emitted no usable media before the deadline.
    #[error("cam_app ingress produced no media")]
    NoMedia,
    /// An ingress packet or byte counter rejected an update.
    #[error("cam_app ingress metric update failed")]
    Metric(#[source] Box<dyn std::error::Error + Send + Sync>),
}

fn metric_error(error: impl std::error::Error + Send + Sync + 'static) -> CamAppIngressError {
    CamAppIngressError::Metric(Box::new(error))
}

/// Read-only subscriber for `cam_app`'s local Annex-B H.264 publisher.
#[derive(Debug)]
pub struct CamAppIngress {
    stream: UnixStream,
    config: CamAppIngressConfig,
    metrics: Arc<Metrics>,
    codecs: Vec<H264Payload>,
    pending: VecDeque<IngressPacket>,
    frame: Vec<u8>,
    sequence_number: u64,
    timestamp: u64,
}

impl CamAppIngress {
    /// Connects, subscribes, and waits for the first self-describing IDR access unit.
    pub async fn connect(
        config: CamAppIngressConfig,
        metrics: Arc<Metrics>,
        context: OperationContext,
    ) -> Result<Self, CamAppIngressError> {
        let station_id = station_id_for_generation(
            config.station_id(),
            std::process::id(),
            context.generation(),
        );
        let mut stream = tokio::select! {
            biased;
            () = context.clone().cancelled() => return Err(CamAppIngressError::Cancelled),
            result = UnixStream::connect(config.socket()) => result?,
        };
        register(&mut stream, station_id, config.topic()).await?;

        let mut frame = Vec::new();
        let mut sps = None;
        let mut pps = None;
        let deadline = Duration::from_millis(NO_MEDIA_TIMEOUT.get());
        let keyframe = tokio::select! {
            biased;
            () = context.cancelled() => return Err(CamAppIngressError::Cancelled),
            result = tokio::time::timeout(
                deadline,
                read_initial_keyframe(&mut stream, config.topic(), &mut frame, &mut sps, &mut pps),
            ) => result.map_err(|_elapsed| CamAppIngressError::NoMedia)??,
        };
        let sps = sps.ok_or_else(invalid_annex_b)?;
        let pps = pps.ok_or_else(invalid_annex_b)?;
        let profile_level_id = profile_level_id(&sps)?;
        let codec = H264Payload::annex_b(
            RTP_PAYLOAD_TYPE,
            RTP_CLOCK_RATE,
            profile_level_id,
            STANDARD.encode(&sps),
            STANDARD.encode(&pps),
        );
        let mut source = Self {
            stream,
            config,
            metrics,
            codecs: vec![codec],
            pending: VecDeque::new(),
            frame,
            sequence_number: 0,
            timestamp: 0,
        };
        source.packetize_access_unit(&keyframe)?;
        Ok(source)
    }

    /// Maps a `CamApp` read failure onto the supervisor retry policy.
    #[must_use]
    pub const fn session_failure(error: &CamAppIngressError) -> SessionFailure {
        match error {
            CamAppIngressError::Cancelled => SessionFailure::Cancelled,
            CamAppIngressError::NoMedia => SessionFailure::NoMedia,
            CamAppIngressError::Transport(_) | CamAppIngressError::Metric(_) => {
                SessionFailure::IngressUnavailable
            }
        }
    }

    /// Returns the H.264 payload contract derived from `cam_app`'s SPS/PPS.
    #[must_use]
    pub fn h264_payloads(&self) -> &[H264Payload] {
        &self.codecs
    }

    async fn read_next_access_unit(&mut self) -> Result<Vec<Range<usize>>, CamAppIngressError> {
        let no_media = Duration::from_millis(NO_MEDIA_TIMEOUT.get());
        loop {
            let packet_type = tokio::time::timeout(
                no_media,
                read_delivery_packet(&mut self.stream, &mut self.frame),
            )
            .await
            .map_err(|_elapsed| CamAppIngressError::NoMedia)??;
            if packet_type == self.config.topic() {
                return annex_b_ranges(&self.frame);
            }
        }
    }

    fn packetize_access_unit(&mut self, ranges: &[Range<usize>]) -> Result<(), CamAppIngressError> {
        let arrival = Instant::now();
        for (nal_index, range) in ranges.iter().enumerate() {
            let last_nal = nal_index == ranges.len().saturating_sub(1);
            let packets = packetize_nal(
                self.frame.get(range.clone()).ok_or_else(invalid_annex_b)?,
                last_nal,
            )?;
            for packet in packets {
                self.push_packet(packet.payload, arrival, packet.marker)?;
            }
        }
        self.timestamp = self.timestamp.wrapping_add(RTP_TIMESTAMP_STEP);
        Ok(())
    }

    fn push_packet(
        &mut self,
        payload: Arc<[u8]>,
        arrival: Instant,
        marker: bool,
    ) -> Result<(), CamAppIngressError> {
        self.metrics
            .inbound_packets
            .increment(PacketCount::new(1))
            .map_err(metric_error)?;
        let bytes = u64::try_from(payload.len()).unwrap_or(u64::MAX);
        self.metrics
            .inbound_bytes
            .increment(Bytes::new(bytes))
            .map_err(metric_error)?;
        let header = IngressRtpHeader::new(
            RTP_PAYLOAD_TYPE,
            self.sequence_number,
            self.timestamp,
            SOURCE_SSRC,
            marker,
        );
        self.sequence_number = self.sequence_number.wrapping_add(1);
        self.pending
            .push_back(IngressPacket::new(header, payload, arrival));
        Ok(())
    }
}

fn packetize_nal(nal: &[u8], last_nal: bool) -> Result<Vec<PacketizedPayload>, CamAppIngressError> {
    if nal.len() <= RTP_PAYLOAD_LIMIT {
        return Ok(vec![PacketizedPayload {
            payload: Arc::from(nal),
            marker: last_nal,
        }]);
    }

    let nal_header = *nal.first().ok_or_else(invalid_annex_b)?;
    let body = nal.get(1..).ok_or_else(invalid_annex_b)?;
    let fragment_limit = RTP_PAYLOAD_LIMIT
        .checked_sub(FU_A_HEADER_BYTES)
        .ok_or_else(invalid_annex_b)?;
    let fragments = body.len().div_ceil(fragment_limit);
    let mut packets = Vec::with_capacity(fragments);
    for (fragment_index, fragment) in body.chunks(fragment_limit).enumerate() {
        let start = fragment_index == 0;
        let end = fragment_index == fragments.saturating_sub(1);
        let mut payload = Vec::with_capacity(FU_A_HEADER_BYTES.saturating_add(fragment.len()));
        payload.push((nal_header & NAL_NRI_MASK) | FU_A_TYPE);
        payload.push(
            (nal_header & NAL_TYPE_MASK)
                | if start { 0x80 } else { 0 }
                | if end { 0x40 } else { 0 },
        );
        payload.extend_from_slice(fragment);
        packets.push(PacketizedPayload {
            payload: Arc::from(payload),
            marker: last_nal && end,
        });
    }
    Ok(packets)
}

impl EncodedPacketSource for CamAppIngress {
    fn drive<'a>(
        &'a mut self,
        controls: IngressControls<'a>,
    ) -> PacketFuture<'a, Result<Option<IngressPacket>, CamAppIngressError>> {
        Box::pin(async move {
            loop {
                if let Some(packet) = self.pending.pop_front() {
                    return Ok(Some(packet));
                }
                tokio::select! {
                    biased;
                    _ = controls.shutdown.wait_for(|cancelled| *cancelled) => return Ok(None),
                    result = self.read_next_access_unit() => {
                        let ranges = result?;
                        self.packetize_access_unit(&ranges)?;
                    }
                }
            }
        })
    }
}

fn station_id_for_generation(
    base: u16,
    process_id: u32,
    generation: crate::limits::Generation,
) -> u16 {
    let base = u64::from(base);
    let span = MAX_STATION_ID.saturating_sub(base).saturating_add(1);
    let offset = u64::from(process_id)
        .wrapping_add(generation.get())
        .wrapping_sub(1)
        .checked_rem(span)
        .unwrap_or(0);
    u16::try_from(base.saturating_add(offset)).unwrap_or(u16::MAX)
}

async fn register(
    stream: &mut UnixStream,
    station_id: u16,
    topic: u32,
) -> Result<(), std::io::Error> {
    let station = u32::from(station_id).to_le_bytes();
    write_delivery_packet(stream, REGISTER_STATION, &station).await?;
    let mut topics = [0_u8; 8];
    topics
        .get_mut(..4)
        .ok_or_else(invalid_io)?
        .copy_from_slice(&station);
    topics
        .get_mut(4..)
        .ok_or_else(invalid_io)?
        .copy_from_slice(&topic.to_le_bytes());
    write_delivery_packet(stream, ADD_TOPICS, &topics).await
}

async fn write_delivery_packet(
    stream: &mut UnixStream,
    packet_type: u32,
    payload: &[u8],
) -> Result<(), std::io::Error> {
    let payload_len = u32::try_from(payload.len()).map_err(|_error| invalid_io())?;
    let mut packet = Vec::with_capacity(HEADER_BYTES.saturating_add(payload.len()));
    packet.extend_from_slice(&payload_len.to_le_bytes());
    packet.extend_from_slice(&packet_type.to_le_bytes());
    packet.extend_from_slice(payload);
    stream.write_all(&packet).await
}

async fn read_delivery_packet(
    stream: &mut UnixStream,
    payload: &mut Vec<u8>,
) -> Result<u32, std::io::Error> {
    let mut header = [0_u8; HEADER_BYTES];
    stream.read_exact(&mut header).await?;
    let payload_len = u32::from_le_bytes(
        header
            .get(..4)
            .ok_or_else(invalid_io)?
            .try_into()
            .map_err(|_error| invalid_io())?,
    );
    let payload_len = usize::try_from(payload_len).map_err(|_error| invalid_io())?;
    if payload_len > MAX_DELIVERY_PAYLOAD_BYTES {
        return Err(invalid_io());
    }
    let packet_type = u32::from_le_bytes(
        header
            .get(4..)
            .ok_or_else(invalid_io)?
            .try_into()
            .map_err(|_error| invalid_io())?,
    );
    payload.resize(payload_len, 0);
    stream.read_exact(payload).await?;
    Ok(packet_type)
}

async fn read_initial_keyframe(
    stream: &mut UnixStream,
    topic: u32,
    frame: &mut Vec<u8>,
    sps: &mut Option<Vec<u8>>,
    pps: &mut Option<Vec<u8>>,
) -> Result<Vec<Range<usize>>, CamAppIngressError> {
    loop {
        let packet_type = read_delivery_packet(stream, frame).await?;
        if packet_type != topic {
            continue;
        }
        let ranges = annex_b_ranges(frame)?;
        let mut idr = false;
        for range in &ranges {
            let nal = frame.get(range.clone()).ok_or_else(invalid_annex_b)?;
            match nal_type(nal)? {
                NAL_IDR => idr = true,
                NAL_SPS => *sps = Some(nal.to_vec()),
                NAL_PPS => *pps = Some(nal.to_vec()),
                _ => {}
            }
        }
        if idr && sps.is_some() && pps.is_some() {
            return Ok(ranges);
        }
    }
}

fn annex_b_ranges(frame: &[u8]) -> Result<Vec<Range<usize>>, CamAppIngressError> {
    let mut starts = Vec::new();
    let mut cursor = 0;
    while let Some(remaining) = frame.get(cursor..) {
        let start_len = if remaining.starts_with(&[0, 0, 0, 1]) {
            4
        } else if remaining.starts_with(&[0, 0, 1]) {
            3
        } else if remaining.len() < 3 {
            break;
        } else {
            cursor = cursor.saturating_add(1);
            continue;
        };
        let start = cursor.saturating_add(start_len);
        starts.push((cursor, start));
        cursor = start;
    }
    if starts.is_empty() || starts.first().is_none_or(|(offset, _)| *offset != 0) {
        return Err(invalid_annex_b());
    }
    let mut ranges = Vec::with_capacity(starts.len());
    for (index, (_, start)) in starts.iter().copied().enumerate() {
        let end = starts
            .get(index.saturating_add(1))
            .map_or(frame.len(), |(offset, _)| *offset);
        if start >= end {
            return Err(invalid_annex_b());
        }
        ranges.push(start..end);
    }
    Ok(ranges)
}

fn nal_type(nal: &[u8]) -> Result<u8, CamAppIngressError> {
    nal.first()
        .map(|header| header & NAL_TYPE_MASK)
        .ok_or_else(invalid_annex_b)
}

fn profile_level_id(sps: &[u8]) -> Result<u32, CamAppIngressError> {
    let profile = *sps.get(1).ok_or_else(invalid_annex_b)?;
    let constraints = *sps.get(2).ok_or_else(invalid_annex_b)?;
    let level = *sps.get(3).ok_or_else(invalid_annex_b)?;
    Ok((u32::from(profile) << 16) | (u32::from(constraints) << 8) | u32::from(level))
}

fn invalid_annex_b() -> CamAppIngressError {
    CamAppIngressError::Transport(invalid_io())
}

fn invalid_io() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "invalid cam_app libdelivery H.264 packet",
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::limits::Generation;
    use crate::metrics::Metrics;

    use super::{
        ADD_TOPICS, CamAppIngress, CamAppIngressConfig, REGISTER_STATION, RTP_PAYLOAD_LIMIT,
        annex_b_ranges, nal_type, packetize_nal, profile_level_id, read_delivery_packet,
        read_initial_keyframe, register, station_id_for_generation, write_delivery_packet,
    };

    #[test]
    fn splits_three_and_four_byte_annex_b_start_codes() -> Result<(), Box<dyn std::error::Error>> {
        let frame = [0, 0, 0, 1, 0x67, 0x64, 0, 0x1f, 0, 0, 1, 0x68, 0xee];

        let ranges = annex_b_ranges(&frame)?;

        assert_eq!(ranges, [4..8, 11..13]);
        let sps_range = ranges.first().ok_or("missing SPS range")?.clone();
        let sps = frame.get(sps_range).ok_or("missing SPS")?;
        assert_eq!(profile_level_id(sps)?, 0x64_001f);
        Ok(())
    }

    #[test]
    fn rotates_station_identity_across_ingress_generations() {
        let first = station_id_for_generation(60_000, 2_431, Generation::new(1));
        let second = station_id_for_generation(60_000, 2_431, Generation::new(2));

        assert_ne!(first, second);
        assert!(first >= 60_000);
        assert!(second >= 60_000);
    }

    #[test]
    fn fragments_large_nal_and_marks_only_access_unit_end() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut nal = vec![0x65];
        nal.resize(RTP_PAYLOAD_LIMIT.saturating_mul(2).saturating_add(1), 0xaa);

        let packets = packetize_nal(&nal, true)?;

        assert_eq!(packets.len(), 3);
        let first = packets.first().ok_or("missing first fragment")?;
        let middle = packets.get(1).ok_or("missing middle fragment")?;
        let last = packets.last().ok_or("missing last fragment")?;
        assert_eq!(first.payload.get(..2), Some([0x7c, 0x85].as_slice()));
        assert_eq!(middle.payload.get(..2), Some([0x7c, 0x05].as_slice()));
        assert_eq!(last.payload.get(..2), Some([0x7c, 0x45].as_slice()));
        assert!(!first.marker);
        assert!(!middle.marker);
        assert!(last.marker);
        assert!(
            packets
                .iter()
                .all(|packet| packet.payload.len() <= RTP_PAYLOAD_LIMIT)
        );
        Ok(())
    }

    #[tokio::test]
    async fn subscribes_and_reads_cam_app_libdelivery_frames()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut subscriber, mut publisher) = tokio::net::UnixStream::pair()?;

        register(&mut subscriber, 60_000, 10_000).await?;

        let mut payload = Vec::new();
        assert_eq!(
            read_delivery_packet(&mut publisher, &mut payload).await?,
            REGISTER_STATION
        );
        assert_eq!(payload, u32::from(60_000_u16).to_le_bytes());
        assert_eq!(
            read_delivery_packet(&mut publisher, &mut payload).await?,
            ADD_TOPICS
        );
        assert_eq!(payload.get(4..), Some(10_000_u32.to_le_bytes().as_slice()));

        let frame = [
            0, 0, 0, 1, 0x67, 0x64, 0, 0x1f, 0, 0, 0, 1, 0x68, 0xee, 0, 0, 0, 1, 0x65, 0xaa,
        ];
        write_delivery_packet(&mut publisher, 10_000, &frame).await?;
        let mut received = Vec::new();
        let mut sps = None;
        let mut pps = None;
        let ranges =
            read_initial_keyframe(&mut subscriber, 10_000, &mut received, &mut sps, &mut pps)
                .await?;

        assert_eq!(received, frame);
        assert_eq!(ranges.len(), 3);
        assert_eq!(sps.as_deref(), Some([0x67, 0x64, 0, 0x1f].as_slice()));
        assert_eq!(pps.as_deref(), Some([0x68, 0xee].as_slice()));
        let idr = received
            .get(ranges.last().ok_or("missing IDR range")?.clone())
            .ok_or("missing IDR payload")?;
        assert_eq!(nal_type(idr)?, 5);
        Ok(())
    }

    #[tokio::test]
    async fn advances_rtp_clock_at_fixed_fifteen_frames_per_second()
    -> Result<(), Box<dyn std::error::Error>> {
        let (stream, _publisher) = tokio::net::UnixStream::pair()?;
        let frame = vec![0, 0, 0, 1, 0x65, 0xaa];
        let ranges = annex_b_ranges(&frame)?;
        let mut source = CamAppIngress {
            stream,
            config: CamAppIngressConfig::default(),
            metrics: Arc::new(Metrics::new()),
            codecs: Vec::new(),
            pending: std::collections::VecDeque::new(),
            frame,
            sequence_number: 0,
            timestamp: 0,
        };

        source.packetize_access_unit(&ranges)?;
        let first = source.pending.pop_front().ok_or("missing first frame")?;
        source.packetize_access_unit(&ranges)?;
        let second = source.pending.pop_front().ok_or("missing second frame")?;

        assert_eq!(first.timestamp, 0);
        assert_eq!(second.timestamp, 6_000);
        assert!(first.marker);
        assert!(second.marker);
        Ok(())
    }
}
