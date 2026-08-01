use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use r2rtc::http::{DownstreamAdapter, MediaError, MediaFuture, MediaSink};
use r2rtc::metrics::Metrics;
use tokio::sync::watch;

use super::{downstream_http, downstream_peer, h264_fixture};

#[derive(Debug)]
struct CountingUnavailable {
    calls: Arc<AtomicUsize>,
}

impl MediaSink for CountingUnavailable {
    fn ready(&self) -> MediaFuture<'_> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(MediaError::Unavailable) })
    }
}

#[derive(Debug)]
struct ViewerConflictSink;

impl MediaSink for ViewerConflictSink {
    fn ready(&self) -> MediaFuture<'_> {
        Box::pin(async { Err(MediaError::ViewerConflict) })
    }
}

#[tokio::test]
async fn viewer_limit_returns_409_before_egress_resources_are_allocated()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: supervised media admission rejects a valid fifth viewer.
    let codec = h264_fixture::codec();
    let peer = downstream_peer::Consumer::new(codec.codec_config()).await?;
    let (address, metrics, shutdown, server) = start(Arc::new(ViewerConflictSink)).await?;

    // When: the valid WebRTC offer reaches media admission.
    let response = downstream_http::post_sdp(address, peer.offer_sdp()).await?;

    // Then: HTTP reports conflict without allocating negotiation, task, or socket resources.
    assert_eq!(response.status, 409);
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.negotiations.get(), 0);
    assert_eq!(snapshot.socket_count.get(), 0);
    assert_eq!(snapshot.application_tasks.get(), 0);
    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn structurally_invalid_raw_sdp_is_rejected_before_media_readiness()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a real HTTP listener whose media boundary records every readiness call.
    let calls = Arc::new(AtomicUsize::new(0));
    let sink = Arc::new(CountingUnavailable {
        calls: Arc::clone(&calls),
    });
    let (address, metrics, shutdown, server) = start(sink).await?;
    let cases = ["not-an-sdp", "v=0\r\nnot-an-sdp\r\n"];

    // When: each raw body carries structurally invalid SDP.
    for body in cases {
        calls.store(0, Ordering::SeqCst);
        let response =
            downstream_http::post(address, "/api/webrtc", "application/sdp", body).await?;

        // Then: the request is rejected before media readiness or resource allocation.
        assert_eq!((response.status, calls.load(Ordering::SeqCst)), (400, 0));
        assert_eq!(response.content_type, None);
        assert!(response.body.is_empty());
        downstream_http::wait_for_cleanup(&metrics).await?;
    }

    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn structurally_invalid_json_sdp_is_rejected_before_media_readiness()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a real HTTP listener whose media boundary records every readiness call.
    let calls = Arc::new(AtomicUsize::new(0));
    let sink = Arc::new(CountingUnavailable {
        calls: Arc::clone(&calls),
    });
    let (address, metrics, shutdown, server) = start(sink).await?;
    let cases = [
        r#"{"type":"offer","sdp":"not-an-sdp"}"#,
        r#"{"type":"offer","sdp":"v=0\r\nnot-an-sdp\r\n"}"#,
    ];

    // When: each valid JSON envelope carries structurally invalid SDP.
    for body in cases {
        calls.store(0, Ordering::SeqCst);
        let response =
            downstream_http::post(address, "/api/webrtc", "application/json", body).await?;

        // Then: the request is rejected before media readiness or resource allocation.
        assert_eq!((response.status, calls.load(Ordering::SeqCst)), (400, 0));
        assert_eq!(response.content_type, None);
        assert!(response.body.is_empty());
        downstream_http::wait_for_cleanup(&metrics).await?;
    }

    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn exact_http_rejections_allocate_no_media_resources()
-> Result<(), Box<dyn std::error::Error>> {
    let calls = Arc::new(AtomicUsize::new(0));
    let sink = Arc::new(CountingUnavailable {
        calls: Arc::clone(&calls),
    });
    let (address, metrics, shutdown, server) = start(sink).await?;
    let oversized = "x".repeat(131_073);
    let cases = [
        ("/api/webrtc", "application/sdp", oversized.as_str(), 413),
        ("/api/webrtc", "text/plain", "v=0\r\n", 415),
        ("/api/webrtc?src=unknown", "application/sdp", "v=0\r\n", 404),
        ("/api/webrtc", "application/sdp", "", 400),
        ("/api/webrtc", "application/json", "{", 400),
    ];

    for (target, content_type, body, expected) in cases {
        let response = downstream_http::post(address, target, content_type, body).await?;
        assert_eq!(response.status, expected);
        assert_eq!(response.content_type, None);
        assert!(response.body.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        downstream_http::wait_for_cleanup(&metrics).await?;
    }

    shutdown.send(true)?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn generic_webrtc_ui_and_management_routes_do_not_exist()
-> Result<(), Box<dyn std::error::Error>> {
    let calls = Arc::new(AtomicUsize::new(0));
    let sink = Arc::new(CountingUnavailable {
        calls: Arc::clone(&calls),
    });
    let (address, metrics, shutdown, server) = start(sink).await?;

    for target in ["/", "/api/ws", "/api/streams", "/api/config", "/whep"] {
        let response = downstream_http::post(address, target, "application/sdp", "v=0\r\n").await?;
        assert_eq!(response.status, 404);
        assert_eq!(response.content_type, None);
        assert!(response.body.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        downstream_http::wait_for_cleanup(&metrics).await?;
    }

    shutdown.send(true)?;
    server.await??;
    Ok(())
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
