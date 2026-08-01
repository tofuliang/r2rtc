#![forbid(unsafe_code)]
#![doc = "Real-socket contracts for the downstream go2rtc-compatible HTTP boundary."]

#[path = "support/http_server.rs"]
#[allow(
    dead_code,
    reason = "shared HTTP support includes limit-only behaviors"
)]
#[doc = "Shared HTTP test support."]
pub mod http_server;

use std::sync::Arc;
use std::time::Duration;

use http_server::{Behavior, FakeAnswerer, TestServer, body, exchange, request, status};
use r2rtc::http::AnswerError;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc};

const OFFER: &str = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\n";
const ANSWER: &str = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 125\r\n";

#[tokio::test]
async fn accepts_sdp() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let wire = request("POST", "/api/webrtc", "application/sdp", OFFER.as_bytes());

    // When
    let response = exchange(server.addr(), &wire).await?;

    // Then
    assert_eq!(status(&response)?, 201);
    assert_eq!(body(&response), ANSWER.as_bytes());
    assert!(std::str::from_utf8(&response)?.contains("content-type: application/sdp"));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn accepts_json() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let offer = serde_json::json!({"type": "offer", "sdp": OFFER}).to_string();
    let wire = request("POST", "/api/webrtc", "application/json", offer.as_bytes());

    // When
    let response = exchange(server.addr(), &wire).await?;

    // Then
    assert_eq!(status(&response)?, 200);
    let answer: Value = serde_json::from_slice(body(&response))?;
    assert_eq!(answer, serde_json::json!({"type": "answer", "sdp": ANSWER}));
    assert!(std::str::from_utf8(&response)?.contains("content-type: application/json"));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn serves_stream_html_viewer() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let wire = b"GET /stream.html?debug=1 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

    // When
    let response = exchange(server.addr(), wire).await?;

    // Then
    assert_eq!(status(&response)?, 200);
    let text = std::str::from_utf8(&response)?;
    assert!(text.contains("content-type: text/html; charset=utf-8"));
    assert!(text.contains("<title>r2rtc viewer</title>"));
    assert!(text.contains("id=\"diagnostics\""));
    assert!(text.contains("id=\"select-diagnostics\""));
    assert!(text.contains("<video id=\"video\" autoplay muted playsinline></video>"));
    assert!(!text.contains(" controls"));
    assert!(text.contains("video.muted = true"));
    assert!(text.contains("id=\"playback-time\""));
    assert!(text.contains(">00:00</p>"));
    assert!(!text.contains("播放 00:00"));
    assert!(text.contains("performance.now() - playbackStartedAt"));
    assert!(text.contains("stopPlaybackClock('disconnected')"));
    assert!(text.contains("stopPlaybackClock('failed')"));
    assert!(text.contains("new Date().toISOString()"));
    assert!(text.contains("playback_seconds"));
    assert!(text.contains("void video.play()"));
    assert!(text.contains("/api/webrtc"));
    assert!(text.contains("height: 100dvh"));
    assert!(text.contains("object-fit: contain"));
    assert!(text.contains("position: fixed"));
    assert!(text.contains("pointer-events: none"));
    assert!(text.contains("icegatheringstatechange"));
    assert!(text.contains("peer.localDescription"));
    assert!(text.contains("body: localDescription.sdp"));
    assert!(text.contains("new URLSearchParams(window.location.search)"));
    assert!(text.contains("get('debug') === '1'"));
    assert!(text.contains("RTCRtpReceiver.getCapabilities('video')"));
    assert!(text.contains("h264OfferSummary(localDescription.sdp)"));
    assert!(text.contains("setDiagnostic('signaling'"));
    assert!(text.contains("setDiagnostic('error'"));
    assert!(text.contains("if (debugMode)"));
    assert!(text.contains("Retry manually after copying diagnostics."));
    assert!(text.contains("connectionstatechange"));
    assert!(text.contains("statusLabel.hidden = message.length === 0"));
    assert!(text.contains("setStatus('')"));
    assert!(!text.contains("setStatus('Connected.')"));
    assert!(text.contains("scheduleReconnect('WebRTC connection failed.')"));
    assert!(text.contains("peer.connectionState === 'disconnected'"));
    assert!(text.contains("currentPeer?.close()"));
    assert!(text.contains("Math.min(1000 * (2 ** retryCount), 10000)"));
    assert!(!text.contains("body: offer.sdp"));
    assert!(!text.contains("720px"));
    assert!(!text.contains("aspect-ratio: 16 / 9"));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn rejects_malformed_oversize_unknown_content_and_path()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let cases = [
        (
            request("POST", "/api/webrtc", "application/json", b"{"),
            400,
        ),
        (
            request(
                "POST",
                "/api/webrtc?src=other",
                "application/sdp",
                OFFER.as_bytes(),
            ),
            404,
        ),
        (
            request("POST", "/api/webrtc", "text/plain", OFFER.as_bytes()),
            415,
        ),
        (request("GET", "/api/webrtc", "application/sdp", b""), 405),
        (
            request(
                "POST",
                "/other?legacy=1",
                "application/sdp",
                OFFER.as_bytes(),
            ),
            404,
        ),
        (
            request(
                "POST",
                "/api/webrtc?extra=1",
                "application/sdp",
                OFFER.as_bytes(),
            ),
            404,
        ),
        (
            request(
                "POST",
                "/api/webrtc",
                "application/sdp",
                &vec![b'x'; 131_073],
            ),
            413,
        ),
    ];

    // When / Then
    for (wire, expected) in cases {
        let response = exchange(server.addr(), &wire).await?;
        assert_eq!(status(&response)?, expected);
        assert_eq!(server.metrics().snapshot().active_viewers.get(), 0);
    }

    let browser_style = exchange(
        server.addr(),
        b"GET /api/webrtc HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await?;
    assert_eq!(status(&browser_style)?, 405);
    assert_eq!(server.metrics().snapshot().active_viewers.get(), 0);

    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn maps_typed_answer_failures() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let cases = [
        (AnswerError::IncompatibleH264, 422),
        (AnswerError::UpstreamProtocol, 502),
    ];

    // When / Then
    for (error, expected) in cases {
        let server = TestServer::start(FakeAnswerer::new(Behavior::Error(error))).await?;
        let wire = request("POST", "/api/webrtc", "application/sdp", OFFER.as_bytes());
        let response = exchange(server.addr(), &wire).await?;
        assert_eq!(status(&response)?, expected);
        assert_eq!(server.metrics().snapshot().active_viewers.get(), 0);
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn rejects_answer_timeout_and_releases_reservation() -> Result<(), Box<dyn std::error::Error>>
{
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Pending)).await?;
    let wire = request("POST", "/api/webrtc", "application/sdp", OFFER.as_bytes());

    // When
    let response = exchange(server.addr(), &wire).await?;

    // Then
    assert_eq!(status(&response)?, 504);
    assert_eq!(server.metrics().snapshot().active_viewers.get(), 0);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_posts_reserve_four_viewers_and_reject_the_fifth()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let (entered_tx, mut entered_rx) = mpsc::channel(4);
    let release = Arc::new(Semaphore::new(0));
    let answerer = FakeAnswerer::new(Behavior::Gated {
        entered: entered_tx,
        release: Arc::clone(&release),
    });
    let server = TestServer::start(answerer).await?;
    let wire = request("POST", "/api/webrtc", "application/sdp", OFFER.as_bytes());
    let mut accepted = Vec::new();
    for _ in 0..4 {
        let address = server.addr();
        let request = wire.clone();
        accepted.push(tokio::spawn(
            async move { exchange(address, &request).await },
        ));
        entered_rx.recv().await.ok_or("answerer did not start")?;
    }

    // When
    let fifth = exchange(server.addr(), &wire).await?;

    // Then
    assert_eq!(status(&fifth)?, 409);
    assert_eq!(server.metrics().snapshot().active_viewers.get(), 4);
    release.add_permits(4);
    for response in accepted {
        assert_eq!(status(&response.await??)?, 201);
    }
    assert_eq!(server.metrics().snapshot().active_viewers.get(), 0);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn rejects_body_read_timeout_and_frees_connection() -> Result<(), Box<dyn std::error::Error>>
{
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let stream = TcpStream::connect(server.addr()).await?;
    let headers = b"POST /api/webrtc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\nContent-Length: 10\r\nConnection: close\r\n\r\nx";
    stream.writable().await?;
    stream.try_write(headers)?;

    // When
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    let mut response = vec![0_u8; 1_024];
    stream.readable().await?;
    let count = stream.try_read(&mut response)?;

    // Then
    assert_eq!(status(response.get(..count).unwrap_or_default())?, 504);
    assert_eq!(server.metrics().snapshot().active_viewers.get(), 0);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn healthz_reports_machine_readable_snapshot() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let wire = b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";

    // When
    let response = exchange(server.addr(), wire).await?;

    // Then
    assert_eq!(status(&response)?, 200);
    let snapshot: Value = serde_json::from_slice(body(&response))?;
    assert_eq!(
        snapshot.get("state"),
        Some(&Value::String("idle".to_owned()))
    );
    server.shutdown().await?;
    Ok(())
}
