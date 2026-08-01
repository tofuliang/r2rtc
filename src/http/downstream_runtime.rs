use std::io;
use std::sync::Arc;

use str0m::Input;
use tokio::sync::{mpsc, watch};

use crate::limits::{Generation, TaskCount};
use crate::media::{FeedbackEvent, FeedbackTrigger, GenerationConfig, RtpGenerationMapper};
use crate::metrics::Metrics;
use crate::session::SocketLease;
use crate::webrtc::{EgressOutput, NegotiatedEgressPeer};

use super::downstream::{ActiveViewer, MediaInput, MediaOwnership, MediaSession};
use super::downstream_transport::{DownstreamTransport, PendingTransport};

#[derive(Debug)]
pub(super) struct DownstreamRuntime {
    pub(super) transport: PendingTransport,
    pub(super) leases: RuntimeLeases,
    pub(super) peer: NegotiatedEgressPeer,
    pub(super) initial: EgressOutput,
    pub(super) session: MediaSession,
    pub(super) metrics: Arc<Metrics>,
    pub(super) shutdown: watch::Receiver<bool>,
}

#[derive(Debug)]
pub(super) struct RuntimeLeases {
    _socket: SocketLease,
    _task: TaskLease,
    _active: Option<ActiveViewer>,
}

impl RuntimeLeases {
    pub(super) const fn new(
        socket: SocketLease,
        task: TaskLease,
        active: Option<ActiveViewer>,
    ) -> Self {
        Self {
            _socket: socket,
            _task: task,
            _active: active,
        }
    }
}

pub(super) async fn run(runtime: DownstreamRuntime) {
    let DownstreamRuntime {
        transport,
        leases,
        peer,
        initial,
        session,
        metrics,
        mut shutdown,
    } = runtime;
    let Ok(Some(transport)) = transport.establish(&mut shutdown).await else {
        return;
    };
    let MediaSession {
        generation,
        codecs: _codecs,
        seed,
        input,
        ownership,
    } = session;
    match input {
        MediaInput::Channel { packets, feedback } => {
            Box::pin(run_channel(ChannelRuntime {
                transport,
                _leases: leases,
                peer,
                initial,
                generation,
                seed,
                packets,
                feedback,
                _ownership: ownership,
                _metrics: metrics,
                shutdown,
            }))
            .await;
        }
        MediaInput::Source(source) => {
            Box::pin(super::downstream_source_runtime::run(
                super::downstream_source_runtime::SourceRuntime {
                    transport,
                    _leases: leases,
                    peer,
                    initial,
                    generation,
                    seed,
                    source,
                    _ownership: ownership,
                    metrics,
                    shutdown,
                },
            ))
            .await;
        }
    }
}

#[derive(Debug)]
struct ChannelRuntime {
    transport: DownstreamTransport,
    _leases: RuntimeLeases,
    peer: NegotiatedEgressPeer,
    initial: EgressOutput,
    generation: Generation,
    seed: crate::media::GenerationSeed,
    packets: mpsc::Receiver<crate::media::AcceptedIngressPacket>,
    feedback: mpsc::Sender<FeedbackEvent>,
    _ownership: Box<dyn MediaOwnership>,
    _metrics: Arc<Metrics>,
    shutdown: watch::Receiver<bool>,
}

async fn run_channel(runtime: ChannelRuntime) {
    let ChannelRuntime {
        mut transport,
        _leases,
        mut peer,
        initial,
        generation,
        seed,
        mut packets,
        feedback,
        _ownership,
        _metrics,
        mut shutdown,
    } = runtime;
    if route_output(&mut transport, &feedback, generation, initial)
        .await
        .is_err()
    {
        return;
    }
    let mut mapper = RtpGenerationMapper::new(
        peer.payload_type(),
        GenerationConfig::new(generation, peer.ssrc(), seed),
    );
    let Ok(receive_buffer_len) = transport.receive_buffer_len() else {
        return;
    };
    let mut buffer = vec![0_u8; receive_buffer_len];
    let mut was_connected = false;
    loop {
        let output = tokio::select! {
            changed = shutdown.wait_for(|stopped| *stopped) => {
                let _result = changed;
                None
            }
            received = transport.receive(&mut buffer) => {
                Some(received
                    .map_err(|_error| ())
                    .and_then(|receive| peer.handle_input(Input::Receive(peer.now(), receive)).map_err(|_error| ())))
            }
            packet = packets.recv(), if peer.is_connected() => {
                let Some(packet) = packet else { break };
                Some(mapper.map_accepted(packet)
                    .map_err(|_error| ())
                    .and_then(|mapped| peer.write_rtp(&mapped).map_err(|_error| ())))
            }
            () = tokio::time::sleep_until(peer.now().into()) => {
                Some(peer.handle_input(Input::Timeout(peer.now())).map_err(|_error| ()))
            }
        };
        let Some(output) = output else { break };
        let Ok(output) = output else { break };
        if route_output(&mut transport, &feedback, generation, output)
            .await
            .is_err()
        {
            break;
        }
        was_connected |= peer.is_connected();
        if was_connected && !peer.is_connected() {
            break;
        }
    }
}

pub(super) fn handle_receive(
    received: io::Result<str0m::net::Receive<'_>>,
    peer: &mut NegotiatedEgressPeer,
) -> Result<EgressOutput, ()> {
    let receive = received.map_err(|_error| ())?;
    peer.handle_input(Input::Receive(std::time::Instant::now(), receive))
        .map_err(|_error| ())
}

pub(super) async fn route_output(
    transport: &mut DownstreamTransport,
    feedback: &mpsc::Sender<FeedbackEvent>,
    generation: Generation,
    output: EgressOutput,
) -> io::Result<()> {
    for kind in output.feedback {
        match feedback.try_send(FeedbackEvent::new(
            generation,
            FeedbackTrigger::Downstream(kind),
        )) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        }
    }
    transport.send(output.transmits).await
}

#[derive(Debug)]
pub(super) struct TaskLease {
    metrics: Arc<Metrics>,
}

impl TaskLease {
    pub(super) fn acquire(metrics: Arc<Metrics>) -> Result<Self, ()> {
        metrics
            .application_tasks
            .try_increment(TaskCount::new(1))
            .map_err(|_error| ())?;
        Ok(Self { metrics })
    }
}

impl Drop for TaskLease {
    fn drop(&mut self) {
        let _result = self
            .metrics
            .application_tasks
            .try_decrement(TaskCount::new(1));
    }
}
