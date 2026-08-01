use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use r2rtc::http::{
    DownstreamAdapter, MediaError, MediaFuture, MediaPacketFuture, MediaPacketSource, MediaSession,
    MediaSink, MediaSourceClosedFuture,
};
use r2rtc::limits::Generation;
use r2rtc::media::{
    AcceptedIngressPacket, GenerationSeed, IngressPacket, IngressRtpHeader, UpstreamKeyframeRequest,
};
use r2rtc::metrics::Metrics;
use tokio::sync::{Mutex, Semaphore, mpsc, watch};

use super::{downstream_http, downstream_peer, h264_fixture, init_crypto};
use readiness_fixtures::{GatedSink, PendingSink};

#[path = "downstream_lifecycle/readiness_fixtures.rs"]
mod readiness_fixtures;

#[derive(Debug)]
struct QueueSink {
    sessions: Mutex<VecDeque<MediaSession>>,
}

#[derive(Debug)]
struct CountingSource {
    next_packet_calls: Arc<AtomicUsize>,
    closed: watch::Receiver<bool>,
    closed_started: mpsc::UnboundedSender<()>,
}

impl MediaPacketSource for CountingSource {
    fn closed(&self) -> MediaSourceClosedFuture {
        let mut closed = self.closed.clone();
        let _result = self.closed_started.send(());
        Box::pin(async move {
            let _result = closed.wait_for(|stopped| *stopped).await;
        })
    }

    fn next_packet(&mut self) -> MediaPacketFuture<'_, Result<IngressPacket, MediaError>> {
        self.next_packet_calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }

    fn request_keyframe(
        &mut self,
        _request: UpstreamKeyframeRequest,
    ) -> MediaPacketFuture<'_, Result<(), MediaError>> {
        Box::pin(async { Ok(()) })
    }
}

impl MediaSink for QueueSink {
    fn ready(&self) -> MediaFuture<'_> {
        Box::pin(async move {
            self.sessions
                .lock()
                .await
                .pop_front()
                .ok_or(MediaError::Unavailable)
        })
    }
}

#[tokio::test]
async fn answer_timeout_cancels_readiness_and_restores_all_gauges()
-> Result<(), Box<dyn std::error::Error>> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(PendingSink {
        cancelled: Arc::clone(&cancelled),
    });
    let (address, metrics, shutdown, server) = start(sink).await?;

    let response = downstream_http::post_sdp(address, "v=0\r\n").await?;

    assert_eq!(response.status, 504);
    assert_eq!(response.content_type, None);
    assert!(response.body.is_empty());
    assert!(cancelled.load(Ordering::SeqCst));
    downstream_http::wait_for_cleanup(&metrics).await?;
    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn second_viewer_conflicts_before_second_sink_socket_or_media_task()
-> Result<(), Box<dyn std::error::Error>> {
    let calls = Arc::new(AtomicUsize::new(0));
    let (entered_tx, mut entered_rx) = mpsc::channel(1);
    let release = Arc::new(Semaphore::new(0));
    let sink = Arc::new(GatedSink {
        calls: Arc::clone(&calls),
        entered: entered_tx,
        release: Arc::clone(&release),
        session: Mutex::new(Some(incompatible_session())),
    });
    let (address, metrics, shutdown, server) = start(sink).await?;
    let first = tokio::spawn(async move { downstream_http::post_sdp(address, "v=0\r\n").await });
    entered_rx
        .recv()
        .await
        .ok_or("first readiness did not start")?;

    let second = downstream_http::post_sdp(address, "v=0\r\n").await?;

    assert_eq!(second.status, 409);
    assert_eq!(second.content_type, None);
    assert!(second.body.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(metrics.snapshot().socket_count.get(), 0);
    release.add_permits(1);
    assert_eq!(first.await??.status, 422);
    downstream_http::wait_for_cleanup(&metrics).await?;
    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn disconnected_consumer_releases_slot_and_next_consumer_receives_media()
-> Result<(), Box<dyn std::error::Error>> {
    init_crypto();
    let payload = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let (first_tx, first_session) = session(20, vec![payload.clone()]);
    let (second_tx, second_session) = session(21, vec![payload]);
    let sink = Arc::new(QueueSink {
        sessions: Mutex::new(VecDeque::from([first_session, second_session])),
    });
    let (address, metrics, shutdown, server) = start(sink).await?;
    let mut first = downstream_peer::Consumer::new(codec.codec_config()).await?;
    let answer = downstream_http::post_sdp(address, first.offer_sdp()).await?;
    first.accept_answer(&answer.body)?;
    first.connect().await?;
    send_packet(&first_tx, 20, 1, false).await?;
    assert!(!first.receive_rtp().await?.marker);

    drop(first);
    downstream_http::wait_for_cleanup_for(&metrics, Duration::from_secs(30)).await?;

    let mut second = downstream_peer::Consumer::new(codec.codec_config()).await?;
    let answer = downstream_http::post_sdp(address, second.offer_sdp()).await?;
    assert_eq!(answer.status, 201);
    second.accept_answer(&answer.body)?;
    second.connect().await?;
    send_packet(&second_tx, 21, 2, true).await?;
    let observed = second.receive_rtp().await?;
    assert_eq!(observed.payload.as_ref(), &[0x65, 0x22]);
    assert!(observed.marker);
    drop(second);
    drop(first_tx);
    drop(second_tx);
    downstream_http::wait_for_cleanup(&metrics).await?;
    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn unconnected_consumer_observes_source_closure_without_reading_packets()
-> Result<(), Box<dyn std::error::Error>> {
    init_crypto();
    let payload = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let next_packet_calls = Arc::new(AtomicUsize::new(0));
    let (source_closed, closed) = watch::channel(false);
    let (closed_started, mut closed_started_rx) = mpsc::unbounded_channel();
    let source = CountingSource {
        next_packet_calls: Arc::clone(&next_packet_calls),
        closed,
        closed_started,
    };
    let session = MediaSession::from_source(
        Generation::new(22),
        vec![payload],
        GenerationSeed::new(100, 180_000, Instant::now()),
        Box::new(source),
        Box::new(()),
    );
    let sink = Arc::new(QueueSink {
        sessions: Mutex::new(VecDeque::from([session])),
    });
    let (address, metrics, shutdown, server) = start(sink).await?;
    let consumer = downstream_peer::Consumer::new(codec.codec_config()).await?;

    let answer = downstream_http::post_sdp(address, consumer.offer_sdp()).await?;
    assert_eq!(answer.status, 201);
    closed_started_rx
        .recv()
        .await
        .ok_or("source closure listener did not start")?;
    assert_eq!(next_packet_calls.load(Ordering::SeqCst), 0);

    source_closed.send(true)?;
    downstream_http::wait_for_cleanup(&metrics).await?;
    assert_eq!(next_packet_calls.load(Ordering::SeqCst), 0);
    drop(consumer);
    shutdown.send(true)?;
    server.await??;
    Ok(())
}

fn incompatible_session() -> MediaSession {
    let (_packets_tx, packets) = mpsc::channel(1);
    let (feedback, _feedback_rx) = mpsc::channel(1);
    MediaSession::new(
        Generation::new(1),
        Vec::new(),
        GenerationSeed::new(1, 1, Instant::now()),
        packets,
        feedback,
        Box::new(()),
    )
}

fn session(
    generation: u64,
    codecs: Vec<r2rtc::signaling::H264Payload>,
) -> (mpsc::Sender<AcceptedIngressPacket>, MediaSession) {
    let (packets_tx, packets) = mpsc::channel(2);
    let (feedback, _feedback_rx) = mpsc::channel(2);
    let session = MediaSession::new(
        Generation::new(generation),
        codecs,
        GenerationSeed::new(100, 180_000, Instant::now()),
        packets,
        feedback,
        Box::new(()),
    );
    (packets_tx, session)
}

async fn send_packet(
    sender: &mpsc::Sender<AcceptedIngressPacket>,
    generation: u64,
    sequence: u16,
    marker: bool,
) -> Result<(), mpsc::error::SendError<AcceptedIngressPacket>> {
    sender
        .send(AcceptedIngressPacket::new(
            Generation::new(generation),
            IngressPacket::new(
                IngressRtpHeader::new(
                    125,
                    u64::from(sequence),
                    u64::from(sequence) * 3_000,
                    55,
                    marker,
                ),
                Arc::from([0x65, if marker { 0x22 } else { 0x11 }]),
                Instant::now(),
            ),
        ))
        .await
}

async fn start(
    sink: Arc<dyn MediaSink>,
) -> Result<
    (
        std::net::SocketAddr,
        Arc<Metrics>,
        watch::Sender<bool>,
        tokio::task::JoinHandle<std::io::Result<()>>,
    ),
    std::io::Error,
> {
    let metrics = Arc::new(Metrics::new());
    let adapter = Arc::new(DownstreamAdapter::new(sink, Arc::clone(&metrics)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let service = r2rtc::http::HttpService::new(adapter, Arc::clone(&metrics));
    let (shutdown, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(r2rtc::http::serve(listener, service, shutdown_rx));
    Ok((address, metrics, shutdown, server))
}
