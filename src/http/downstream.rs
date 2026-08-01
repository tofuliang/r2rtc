use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use str0m::Candidate;
use str0m::net::TcpType;
use thiserror::Error;
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::JoinSet;

use crate::limits::Generation;
use crate::media::{
    AcceptedIngressPacket, FeedbackEvent, GenerationSeed, IngressPacket, UpstreamKeyframeRequest,
};
use crate::metrics::Metrics;
use crate::session::SocketLease;
use crate::signaling::H264Payload;
use crate::webrtc::{EgressError, EgressPeer};

use super::downstream_transport::PendingTransport;
use super::reservation::NegotiationReservation;
use super::{AnswerError, AnswerFuture, AnswerSdp, OfferSdp, WebRtcAnswerer};

/// Borrowing future returned by an upstream media readiness provider.
pub type MediaFuture<'a> =
    Pin<Box<dyn Future<Output = Result<MediaSession, MediaError>> + Send + 'a>>;

/// Borrowing future returned by a live upstream packet source.
pub type MediaPacketFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Independently owned notification that a live packet source has closed.
pub type MediaSourceClosedFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Provides one reserved, codec-ready upstream media session.
pub trait MediaSink: Debug + Send + Sync {
    /// Reserves the sole source and waits until its H.264 description is ready.
    fn ready(&self) -> MediaFuture<'_>;
}

/// Supplies authenticated ingress packets and accepts semantic keyframe requests.
pub trait MediaPacketSource: Debug + Send {
    /// Completes when the source can no longer produce packets.
    fn closed(&self) -> MediaSourceClosedFuture {
        Box::pin(std::future::pending())
    }

    /// Returns the next authenticated packet without decoding it.
    fn next_packet(&mut self) -> MediaPacketFuture<'_, Result<IngressPacket, MediaError>>;

    /// Sends one coalesced semantic keyframe request upstream.
    fn request_keyframe(
        &mut self,
        request: UpstreamKeyframeRequest,
    ) -> MediaPacketFuture<'_, Result<(), MediaError>>;

    /// Reports and clears subscriber-local continuity loss from bounded fanout.
    fn take_recovery(&mut self) -> bool {
        false
    }
}

/// Opaque ownership retained for the lifetime of one downstream peer.
pub trait MediaOwnership: Debug + Send {}

impl<T: Debug + Send> MediaOwnership for T {}

/// Codec-ready packet and feedback channels owned by one source generation.
#[derive(Debug)]
pub struct MediaSession {
    pub(super) generation: Generation,
    pub(super) codecs: Vec<H264Payload>,
    pub(super) seed: GenerationSeed,
    pub(super) input: MediaInput,
    pub(super) ownership: Box<dyn MediaOwnership>,
}

#[derive(Debug)]
pub(super) enum MediaInput {
    Channel {
        packets: mpsc::Receiver<AcceptedIngressPacket>,
        feedback: mpsc::Sender<FeedbackEvent>,
    },
    Source(Box<dyn MediaPacketSource>),
}

impl MediaSession {
    /// Creates one bounded media session with explicit mapping coordinates.
    pub fn new(
        generation: Generation,
        codecs: Vec<H264Payload>,
        seed: GenerationSeed,
        packets: mpsc::Receiver<AcceptedIngressPacket>,
        feedback: mpsc::Sender<FeedbackEvent>,
        ownership: Box<dyn MediaOwnership>,
    ) -> Self {
        Self {
            generation,
            codecs,
            seed,
            input: MediaInput::Channel { packets, feedback },
            ownership,
        }
    }

    /// Creates one session backed by a live authenticated packet source.
    pub fn from_source(
        generation: Generation,
        codecs: Vec<H264Payload>,
        seed: GenerationSeed,
        source: Box<dyn MediaPacketSource>,
        ownership: Box<dyn MediaOwnership>,
    ) -> Self {
        Self {
            generation,
            codecs,
            seed,
            input: MediaInput::Source(source),
            ownership,
        }
    }
}

/// Typed upstream readiness failures visible to the HTTP adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum MediaError {
    /// The supervised ingress already serves its maximum viewer count.
    #[error("viewer limit reached")]
    ViewerConflict,
    /// The ready source has no compatible H.264 description.
    #[error("upstream has no compatible H.264 codec")]
    IncompatibleH264,
    /// Source reservation or readiness failed.
    #[error("upstream media readiness failed")]
    Unavailable,
}

/// Production downstream answerer and UDP peer owner.
#[derive(Debug)]
pub struct DownstreamAdapter {
    media: Arc<dyn MediaSink>,
    metrics: Arc<Metrics>,
    workers: Mutex<JoinSet<()>>,
    active: Arc<AtomicBool>,
    shutdown: watch::Sender<bool>,
    supervised: bool,
}

impl DownstreamAdapter {
    /// Creates an answerer without opening sockets or starting work.
    #[must_use]
    pub fn new(media: Arc<dyn MediaSink>, metrics: Arc<Metrics>) -> Self {
        Self::with_supervision(media, metrics, false)
    }

    /// Creates an answerer whose viewer lifecycle is owned by a session supervisor.
    #[must_use]
    pub fn new_supervised(media: Arc<dyn MediaSink>, metrics: Arc<Metrics>) -> Self {
        Self::with_supervision(media, metrics, true)
    }

    fn with_supervision(
        media: Arc<dyn MediaSink>,
        metrics: Arc<Metrics>,
        supervised: bool,
    ) -> Self {
        let (shutdown, _shutdown_rx) = watch::channel(false);
        Self {
            media,
            metrics,
            workers: Mutex::new(JoinSet::new()),
            active: Arc::new(AtomicBool::new(false)),
            shutdown,
            supervised,
        }
    }

    /// Stops and joins every downstream worker owned by this adapter.
    pub async fn shutdown(&self) -> Result<(), DownstreamShutdownError> {
        let _result = self.shutdown.send(true);
        let mut workers = self.workers.lock().await;
        while let Some(result) = workers.join_next().await {
            result.map_err(DownstreamShutdownError::WorkerJoin)?;
        }
        Ok(())
    }
}

impl WebRtcAnswerer for DownstreamAdapter {
    fn answer<'a>(&'a self, offer: &'a OfferSdp) -> AnswerFuture<'a> {
        Box::pin(async move {
            let active = if self.supervised {
                None
            } else {
                Some(ActiveViewer::acquire(Arc::clone(&self.active))?)
            };
            let session = self.media.ready().await.map_err(map_media_error)?;
            let _negotiation = if self.supervised {
                Some(
                    NegotiationReservation::acquire(Arc::clone(&self.metrics))
                        .map_err(|()| AnswerError::ViewerConflict)?,
                )
            } else {
                None
            };
            if session.codecs.is_empty() {
                return Err(AnswerError::IncompatibleH264);
            }
            let tcp = offer.requires_tcp_passive();
            let transport = PendingTransport::bind(offer.candidate_ip(), tcp)
                .await
                .map_err(|_error| AnswerError::UpstreamProtocol)?;
            let socket_lease = SocketLease::acquire(Arc::clone(&self.metrics))
                .map_err(|_error| AnswerError::UpstreamProtocol)?;
            let address = transport
                .local_addr()
                .map_err(|_error| AnswerError::UpstreamProtocol)?;
            let mut peer = EgressPeer::new(Instant::now());
            let candidate = if tcp {
                Candidate::builder()
                    .tcp()
                    .host(address)
                    .tcptype(TcpType::Passive)
                    .build()
            } else {
                Candidate::builder().udp().host(address).build()
            }
            .map_err(|_error| AnswerError::UpstreamProtocol)?;
            peer.add_local_candidate(candidate)
                .map_err(|error| map_egress_error(&error))?;
            let (peer, answer, initial) = peer
                .accept_offer(offer.as_str(), &session.codecs)
                .map_err(|error| map_egress_error(&error))?;
            let answer = AnswerSdp::new(answer.to_sdp_string())?;
            let task_lease =
                super::downstream_runtime::TaskLease::acquire(Arc::clone(&self.metrics))
                    .map_err(|()| AnswerError::UpstreamProtocol)?;
            let metrics = Arc::clone(&self.metrics);
            let mut workers = self.workers.lock().await;
            while let Some(_completed) = workers.try_join_next() {}
            workers.spawn(super::downstream_runtime::run(
                super::downstream_runtime::DownstreamRuntime {
                    transport,
                    leases: super::downstream_runtime::RuntimeLeases::new(
                        socket_lease,
                        task_lease,
                        active,
                    ),
                    peer,
                    initial,
                    session,
                    metrics,
                    shutdown: self.shutdown.subscribe(),
                },
            ));
            drop(workers);
            Ok(answer)
        })
    }

    fn owns_request_lifecycle(&self) -> bool {
        self.supervised
    }
}

/// Failure while joining an owned downstream worker.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DownstreamShutdownError {
    /// An owned worker panicked or was cancelled unexpectedly.
    #[error("downstream worker join failed")]
    WorkerJoin(#[source] tokio::task::JoinError),
}

#[derive(Debug)]
pub(super) struct ActiveViewer(Arc<AtomicBool>);

impl ActiveViewer {
    fn acquire(active: Arc<AtomicBool>) -> Result<Self, AnswerError> {
        active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_active| AnswerError::ViewerConflict)?;
        Ok(Self(active))
    }
}

impl Drop for ActiveViewer {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

const fn map_media_error(error: MediaError) -> AnswerError {
    match error {
        MediaError::ViewerConflict => AnswerError::ViewerConflict,
        MediaError::IncompatibleH264 => AnswerError::IncompatibleH264,
        MediaError::Unavailable => AnswerError::UpstreamProtocol,
    }
}

const fn map_egress_error(error: &EgressError) -> AnswerError {
    match error {
        EgressError::IncompatibleH264 => AnswerError::IncompatibleH264,
        EgressError::MalformedOffer
        | EgressError::CandidateLimit
        | EgressError::MissingSdpStream
        | EgressError::SsrcMismatch { .. }
        | EgressError::PayloadTypeMismatch { .. }
        | EgressError::PayloadType(_)
        | EgressError::Rtc(_) => AnswerError::UpstreamProtocol,
    }
}
