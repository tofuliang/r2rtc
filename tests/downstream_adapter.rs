#![forbid(unsafe_code)]
#![doc = "Real-socket downstream HTTP WebRTC adapter scenarios."]

use std::sync::{Arc, Once};
use std::time::Instant;

use r2rtc::http::{DownstreamAdapter, MediaFuture, MediaSession, MediaSink};
use r2rtc::limits::Generation;
use r2rtc::media::{AcceptedIngressPacket, GenerationSeed, IngressPacket, IngressRtpHeader};
use r2rtc::metrics::Metrics;
use str0m::media::KeyframeRequestKind;
use tokio::sync::{Mutex, mpsc, watch};

#[path = "cases/downstream_failures.rs"]
mod downstream_failures;
#[path = "support/downstream_http.rs"]
#[doc = "Raw loopback HTTP helpers for downstream adapter tests."]
pub mod downstream_http;
#[path = "cases/downstream_lifecycle.rs"]
mod downstream_lifecycle;
#[path = "support/downstream_peer.rs"]
#[doc = "Real str0m consumer helpers for downstream adapter tests."]
pub mod downstream_peer;
/// Fixed CamApp H.264 payload semantics.
#[path = "support/h264_fixture.rs"]
pub mod h264_fixture;

#[derive(Debug)]
struct OneSession {
    session: Mutex<Option<MediaSession>>,
}

impl MediaSink for OneSession {
    fn ready(&self) -> MediaFuture<'_> {
        Box::pin(async move {
            self.session
                .lock()
                .await
                .take()
                .ok_or(r2rtc::http::MediaError::Unavailable)
        })
    }
}

#[tokio::test]
async fn raw_sdp_delivers_decrypted_rtp_feedback_and_cleanup()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a codec-ready source, real HTTP listener, and real UDP str0m consumer.
    init_crypto();
    let payload = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let (packets_tx, packets_rx) = mpsc::channel(4);
    let (feedback_tx, mut feedback_rx) = mpsc::channel(4);
    let session = MediaSession::new(
        Generation::new(18),
        vec![payload],
        GenerationSeed::new(9, 90_000, Instant::now()),
        packets_rx,
        feedback_tx,
        Box::new(()),
    );
    let metrics = Arc::new(Metrics::new());
    let sink = Arc::new(OneSession {
        session: Mutex::new(Some(session)),
    });
    let adapter = Arc::new(DownstreamAdapter::new(sink, Arc::clone(&metrics)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let service = r2rtc::http::HttpService::new(adapter, Arc::clone(&metrics));
    let (shutdown, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(r2rtc::http::serve(listener, service, shutdown_rx));
    let mut peer = downstream_peer::Consumer::new(codec.codec_config()).await?;

    // When: raw SDP signaling completes and an opaque H.264 packet enters the media boundary.
    let response = downstream_http::post_sdp(address, peer.offer_sdp()).await?;
    assert_eq!(response.status, 201);
    assert_eq!(response.content_type.as_deref(), Some("application/sdp"));
    assert!(response.body.contains(" 127.0.0.1 "));
    peer.accept_answer(&response.body)?;
    peer.connect().await?;
    let conflict = downstream_http::post_sdp(address, peer.offer_sdp()).await?;
    assert_eq!(conflict.status, 409);
    let payload: Arc<[u8]> = Arc::from([0x65, 0x88, 0x84, 0x21]);
    packets_tx
        .send(AcceptedIngressPacket::new(
            Generation::new(18),
            IngressPacket::new(
                IngressRtpHeader::new(125, 77, 12_345, 55, true),
                Arc::clone(&payload),
                Instant::now(),
            ),
        ))
        .await?;
    let observed = peer.receive_rtp().await?;

    // Then: SRTP decrypts the unchanged payload and semantic PLI/FIR reach the bounded channel.
    assert_eq!(observed.payload, payload);
    assert!(observed.marker);
    assert_eq!(observed.payload_type, peer.negotiated_payload_type()?);
    assert_eq!(observed.ssrc, peer.negotiated_ssrc()?);
    peer.request_keyframe(KeyframeRequestKind::Pli)?;
    assert_eq!(
        peer.drive_feedback(&mut feedback_rx).await?,
        r2rtc::media::EgressFeedback::Pli
    );
    peer.request_keyframe(KeyframeRequestKind::Fir)?;
    assert_eq!(
        peer.drive_feedback(&mut feedback_rx).await?,
        r2rtc::media::EgressFeedback::Fir
    );
    drop(peer);
    drop(packets_tx);
    downstream_http::wait_for_cleanup(&metrics).await?;
    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn incompatible_h264_returns_exact_status_without_transport()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: readiness succeeds without an approved H.264 codec.
    let (_packets_tx, packets) = mpsc::channel(1);
    let (feedback, _feedback_rx) = mpsc::channel(1);
    let session = MediaSession::new(
        Generation::new(1),
        Vec::new(),
        GenerationSeed::new(1, 1, Instant::now()),
        packets,
        feedback,
        Box::new(()),
    );
    let metrics = Arc::new(Metrics::new());
    let sink = Arc::new(OneSession {
        session: Mutex::new(Some(session)),
    });
    let adapter = Arc::new(DownstreamAdapter::new(sink, Arc::clone(&metrics)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let service = r2rtc::http::HttpService::new(adapter, Arc::clone(&metrics));
    let (shutdown, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(r2rtc::http::serve(listener, service, shutdown_rx));

    // When: a legal raw SDP request reaches the answerer.
    let response = downstream_http::post_sdp(address, "v=0\r\n").await?;

    // Then: incompatibility maps to 422 and no UDP or task resource was acquired.
    assert_eq!(response.status, 422);
    assert_eq!(response.content_type, None);
    assert!(response.body.is_empty());
    downstream_http::wait_for_cleanup(&metrics).await?;
    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn json_offer_returns_json_answer() -> Result<(), Box<dyn std::error::Error>> {
    // Given: the same codec-ready adapter is exposed through a real loopback HTTP listener.
    init_crypto();
    let payload = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let (packets_tx, packets) = mpsc::channel(1);
    let (feedback, _feedback_rx) = mpsc::channel(1);
    let session = MediaSession::new(
        Generation::new(19),
        vec![payload],
        GenerationSeed::new(10, 180_000, Instant::now()),
        packets,
        feedback,
        Box::new(()),
    );
    let metrics = Arc::new(Metrics::new());
    let sink = Arc::new(OneSession {
        session: Mutex::new(Some(session)),
    });
    let adapter = Arc::new(DownstreamAdapter::new(sink, Arc::clone(&metrics)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let concrete = Arc::clone(&adapter);
    let answerer: Arc<dyn r2rtc::http::WebRtcAnswerer> = concrete;
    let service = r2rtc::http::HttpService::new(answerer, Arc::clone(&metrics));
    let (shutdown, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(r2rtc::http::serve(listener, service, shutdown_rx));
    let mut peer = downstream_peer::Consumer::new(codec.codec_config()).await?;

    // When: the real consumer sends the approved JSON offer envelope.
    let response = downstream_http::post_json(address, peer.offer_sdp()).await?;

    // Then: the JSON answer preserves its wire form and exact 200 status.
    assert_eq!(response.status, 200);
    assert_eq!(response.content_type.as_deref(), Some("application/json"));
    let answer: serde_json::Value = serde_json::from_str(&response.body)?;
    let sdp = answer
        .get("sdp")
        .and_then(serde_json::Value::as_str)
        .ok_or("JSON answer SDP missing")?;
    peer.accept_answer(sdp)?;
    peer.connect().await?;
    let payload: Arc<[u8]> = Arc::from([0x41, 0x99, 0x01]);
    packets_tx
        .send(AcceptedIngressPacket::new(
            Generation::new(19),
            IngressPacket::new(
                IngressRtpHeader::new(125, 88, 45_000, 66, true),
                Arc::clone(&payload),
                Instant::now(),
            ),
        ))
        .await?;
    let observed = peer.receive_rtp().await?;
    assert_eq!(observed.payload, payload);
    assert!(observed.marker);
    assert_eq!(observed.payload_type, peer.negotiated_payload_type()?);
    assert_eq!(observed.ssrc, peer.negotiated_ssrc()?);
    shutdown.send(true)?;
    server.await??;
    drop(peer);
    drop(packets_tx);
    drop(adapter);
    downstream_http::wait_for_cleanup(&metrics).await?;
    Ok(())
}

#[tokio::test]
async fn candidate_less_offer_receives_passive_tcp_candidate()
-> Result<(), Box<dyn std::error::Error>> {
    init_crypto();
    let payload = h264_fixture::payload();
    let codec = h264_fixture::codec();
    let (_packets_tx, packets) = mpsc::channel(1);
    let (feedback, _feedback_rx) = mpsc::channel(1);
    let session = MediaSession::new(
        Generation::new(20),
        vec![payload],
        GenerationSeed::new(11, 270_000, Instant::now()),
        packets,
        feedback,
        Box::new(()),
    );
    let metrics = Arc::new(Metrics::new());
    let sink = Arc::new(OneSession {
        session: Mutex::new(Some(session)),
    });
    let adapter = Arc::new(DownstreamAdapter::new(sink, Arc::clone(&metrics)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let concrete = Arc::clone(&adapter);
    let answerer: Arc<dyn r2rtc::http::WebRtcAnswerer> = concrete;
    let service = r2rtc::http::HttpService::new(answerer, Arc::clone(&metrics));
    let (shutdown, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(r2rtc::http::serve(listener, service, shutdown_rx));
    let peer = downstream_peer::Consumer::new(codec.codec_config()).await?;
    let offer = peer
        .offer_sdp()
        .lines()
        .filter(|line| !line.starts_with("a=candidate:"))
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n";

    let response = downstream_http::post_sdp(address, &offer).await?;

    assert_eq!(response.status, 201);
    assert!(response.body.lines().any(|line| {
        line.starts_with("a=candidate:")
            && line.contains(" tcp ")
            && line.contains(" tcptype passive")
    }));
    assert!(
        !response
            .body
            .lines()
            .any(|line| { line.starts_with("a=candidate:") && line.contains(" udp ") })
    );
    adapter.shutdown().await?;
    shutdown.send(true)?;
    server.await??;
    downstream_http::wait_for_cleanup(&metrics).await?;
    Ok(())
}

fn init_crypto() {
    static INIT: Once = Once::new();
    INIT.call_once(|| str0m::crypto::from_feature_flags().install_process_default());
}
