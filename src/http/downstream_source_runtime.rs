use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::Input;
use tokio::sync::watch;

use crate::limits::{
    Bytes, DOWNSTREAM_CONNECT_TIMEOUT, Generation, PacketCount, REORDER_WINDOW_DELAY,
};
use crate::media::{
    FeedbackCoalescer, FeedbackEvent, FeedbackTrigger, GenerationConfig, GenerationSeed,
    MediaQueue, QueuedFrame, RtpGenerationMapper, RtpReorderBuffer,
};
use crate::metrics::Metrics;
use crate::webrtc::{EgressOutput, NegotiatedEgressPeer};

use super::downstream::{MediaOwnership, MediaPacketSource, MediaSourceClosedFuture};
use super::downstream_runtime::{RuntimeLeases, handle_receive};
use super::downstream_transport::DownstreamTransport;

#[derive(Debug)]
pub(super) struct SourceRuntime {
    pub(super) transport: DownstreamTransport,
    pub(super) _leases: RuntimeLeases,
    pub(super) peer: NegotiatedEgressPeer,
    pub(super) initial: EgressOutput,
    pub(super) generation: Generation,
    pub(super) seed: GenerationSeed,
    pub(super) source: Box<dyn MediaPacketSource>,
    pub(super) _ownership: Box<dyn MediaOwnership>,
    pub(super) metrics: Arc<Metrics>,
    pub(super) shutdown: watch::Receiver<bool>,
}

pub(super) async fn run(runtime: SourceRuntime) {
    let SourceRuntime {
        mut transport,
        _leases,
        mut peer,
        initial,
        generation,
        seed,
        mut source,
        _ownership,
        metrics,
        mut shutdown,
    } = runtime;
    let mut pipeline = Pipeline::new(generation, &metrics);
    if route_output(&mut transport, source.as_mut(), &mut pipeline, initial)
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
    let mut source_closed = source.closed();
    if !connect_peer(
        &mut transport,
        &mut peer,
        source.as_mut(),
        &mut pipeline,
        &mut source_closed,
        &mut shutdown,
        &mut buffer,
    )
    .await
    {
        return;
    }
    let connected_at = Instant::now();
    loop {
        let outcome: Result<Vec<EgressOutput>, &'static str> = tokio::select! {
            changed = shutdown.wait_for(|stopped| *stopped) => {
                let _result = changed;
                Err("shutdown")
            }
            () = &mut source_closed => Err("source_closed"),
            received = transport.receive(&mut buffer) => match received {
                Ok(receive) => peer
                    .handle_input(Input::Receive(Instant::now(), receive))
                    .map(|output| vec![output])
                    .map_err(|error| {
                        log_viewer_error(generation, connected_at, "peer_input_error", &error);
                        "peer_input_error"
                    }),
                Err(error) => {
                    log_viewer_error(generation, connected_at, "transport_receive_error", &error);
                    Err("transport_receive_error")
                }
            },
            frame = pipeline.next_frame(source.as_mut()) => {
                handle_frame(
                    frame,
                    &mut mapper,
                    &mut peer,
                    &metrics,
                )
                .map_err(|()| "media_pipeline_error")
            }
            () = tokio::time::sleep_until(peer.now().into()) => {
                peer.handle_input(Input::Timeout(peer.now()))
                    .map(|output| vec![output])
                    .map_err(|_error| "peer_timeout_error")
            }
        };
        let outputs = match outcome {
            Ok(outputs) => outputs,
            Err(reason) => {
                log_viewer_end(generation, connected_at, reason);
                break;
            }
        };
        for output in outputs {
            if route_output(&mut transport, source.as_mut(), &mut pipeline, output)
                .await
                .is_err()
            {
                log_viewer_end(generation, connected_at, "transport_output_error");
                return;
            }
        }
        if !peer.is_connected() {
            log_viewer_end(generation, connected_at, "peer_disconnected");
            break;
        }
    }
}

async fn connect_peer(
    transport: &mut DownstreamTransport,
    peer: &mut NegotiatedEgressPeer,
    source: &mut dyn MediaPacketSource,
    pipeline: &mut Pipeline<'_>,
    source_closed: &mut MediaSourceClosedFuture,
    shutdown: &mut watch::Receiver<bool>,
    buffer: &mut [u8],
) -> bool {
    let connect_deadline =
        tokio::time::sleep(Duration::from_millis(DOWNSTREAM_CONNECT_TIMEOUT.get()));
    tokio::pin!(connect_deadline);
    while !peer.is_connected() {
        let output = tokio::select! {
            changed = shutdown.wait_for(|stopped| *stopped) => {
                let _result = changed;
                None
            }
            () = &mut *source_closed => None,
            received = transport.receive(buffer) => {
                Some(handle_receive(received, peer))
            }
            () = tokio::time::sleep_until(peer.now().into()) => {
                Some(peer.handle_input(Input::Timeout(peer.now())).map_err(|_error| ()))
            }
            () = &mut connect_deadline => None,
        };
        let Some(Ok(output)) = output else {
            return false;
        };
        if route_output(transport, source, pipeline, output)
            .await
            .is_err()
        {
            return false;
        }
    }
    true
}

fn log_viewer_end(generation: Generation, connected_at: Instant, reason: &'static str) {
    let connected_millis =
        u64::try_from(connected_at.elapsed().as_millis()).map_or(u64::MAX, |value| value);
    tracing::info!(
        generation = generation.get(),
        connected_millis,
        reason,
        "downstream viewer ended"
    );
}

fn log_viewer_error(
    generation: Generation,
    connected_at: Instant,
    reason: &'static str,
    error: &dyn std::fmt::Debug,
) {
    let connected_millis =
        u64::try_from(connected_at.elapsed().as_millis()).map_or(u64::MAX, |value| value);
    tracing::info!(
        generation = generation.get(),
        connected_millis,
        reason,
        error = ?error,
        "downstream viewer input failed"
    );
}

fn handle_frame(
    frame: Result<QueuedFrame, ()>,
    mapper: &mut RtpGenerationMapper,
    peer: &mut NegotiatedEgressPeer,
    metrics: &Metrics,
) -> Result<Vec<EgressOutput>, ()> {
    let frame = frame?;
    let mut outputs = Vec::with_capacity(frame.packets().len());
    for packet in frame.packets() {
        let outbound = mapper.map_accepted(packet.clone()).map_err(|_error| ())?;
        let bytes = u64::try_from(outbound.payload().len()).map_err(|_error| ())?;
        let output = peer.write_rtp(&outbound).map_err(|_error| ())?;
        metrics
            .outbound_packets
            .increment(PacketCount::new(1))
            .map_err(|_error| ())?;
        metrics
            .outbound_bytes
            .increment(Bytes::new(bytes))
            .map_err(|_error| ())?;
        outputs.push(output);
    }
    Ok(outputs)
}

async fn route_output(
    transport: &mut DownstreamTransport,
    source: &mut dyn MediaPacketSource,
    pipeline: &mut Pipeline<'_>,
    output: EgressOutput,
) -> io::Result<()> {
    for kind in output.feedback {
        pipeline
            .feedback
            .record(FeedbackEvent::new(
                pipeline.generation,
                FeedbackTrigger::Downstream(kind),
            ))
            .map_err(io::Error::other)?;
    }
    transport.send(output.transmits).await?;
    pipeline.flush_feedback(source).await
}

#[derive(Debug)]
struct Pipeline<'a> {
    generation: Generation,
    reorder: RtpReorderBuffer<'a>,
    queue: MediaQueue<'a>,
    feedback: FeedbackCoalescer,
}

impl<'a> Pipeline<'a> {
    const fn new(generation: Generation, metrics: &'a Metrics) -> Self {
        Self {
            generation,
            reorder: RtpReorderBuffer::new(generation, metrics),
            queue: MediaQueue::new(generation, metrics),
            feedback: FeedbackCoalescer::new(generation),
        }
    }

    async fn next_frame(&mut self, source: &mut dyn MediaPacketSource) -> Result<QueuedFrame, ()> {
        loop {
            if source.take_recovery() {
                self.reorder.cancel().map_err(|_error| ())?;
                self.queue.cancel().map_err(|_error| ())?;
                self.feedback
                    .record(FeedbackEvent::new(
                        self.generation,
                        FeedbackTrigger::ContinuityLoss,
                    ))
                    .map_err(|_error| ())?;
            }
            if let Some(frame) = self.queue.pop_frame().map_err(|_error| ())? {
                return Ok(frame);
            }
            let batch = tokio::select! {
                packet = source.next_packet() => {
                    let packet = packet.map_err(|_error| ())?;
                    self.reorder.push(self.generation, packet).map_err(|_error| ())?
                }
                () = tokio::time::sleep(Duration::from_millis(REORDER_WINDOW_DELAY.get())) => {
                    self.reorder.flush_due(Instant::now()).map_err(|_error| ())?
                }
            };
            for packet in batch.into_packets() {
                let outcome = self.queue.enqueue(packet).map_err(|_error| ())?;
                if let Some(event) = outcome.keyframe_request() {
                    self.feedback.record(event).map_err(|_error| ())?;
                }
            }
            if self.queue.waiting_for_idr() {
                self.feedback
                    .record(FeedbackEvent::new(
                        self.generation,
                        FeedbackTrigger::MediaQueueLoss,
                    ))
                    .map_err(|_error| ())?;
            }
            self.flush_feedback(source).await.map_err(|_error| ())?;
        }
    }

    async fn flush_feedback(&mut self, source: &mut dyn MediaPacketSource) -> io::Result<()> {
        if let Some(request) = self.feedback.take_due(Instant::now()) {
            source
                .request_keyframe(request)
                .await
                .map_err(io::Error::other)?;
        }
        Ok(())
    }
}
