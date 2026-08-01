#![forbid(unsafe_code)]
#![doc = "Reservation and connection limits for the downstream HTTP boundary."]

#[path = "support/http_server.rs"]
#[allow(
    dead_code,
    reason = "shared HTTP support includes contract-only behaviors"
)]
#[doc = "Shared HTTP test support."]
pub mod http_server;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use http_server::{Behavior, FakeAnswerer, TestServer, exchange, request, status};
use tokio::net::TcpStream;

const OFFER: &str = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\n";
const ANSWER: &str = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 125\r\n";

#[tokio::test]
async fn unknown_source_fails_before_answer_allocation() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let calls = Arc::new(AtomicUsize::new(0));
    let answerer = FakeAnswerer::new(Behavior::CountingAnswer {
        answer: ANSWER,
        calls: Arc::clone(&calls),
    });
    let server = TestServer::start(answerer).await?;
    let wire = request(
        "POST",
        "/api/webrtc?src=unknown",
        "application/sdp",
        OFFER.as_bytes(),
    );

    // When
    let response = exchange(server.addr(), &wire).await?;

    // Then
    assert_eq!(status(&response)?, 404);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let snapshot = server.metrics().snapshot();
    assert_eq!(snapshot.active_viewers.get(), 0);
    assert_eq!(snapshot.negotiations.get(), 0);
    assert_eq!(snapshot.socket_count.get(), 0);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn ninth_http_connection_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let mut held = Vec::new();
    for _index in 0..8 {
        held.push(TcpStream::connect(server.addr()).await?);
    }
    tokio::time::timeout(Duration::from_secs(1), async {
        while server.metrics().snapshot().http_connections.get() != 8 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    let wire = request("GET", "/healthz", "application/sdp", b"");

    // When
    let response = exchange(server.addr(), &wire).await?;

    // Then
    assert_eq!(status(&response)?, 503);
    assert_eq!(server.metrics().snapshot().http_connections.get(), 8);
    drop(held);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn incomplete_headers_time_out_without_stopping_server()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let stream = TcpStream::connect(server.addr()).await?;
    stream.writable().await?;
    stream.try_write(b"POST /api/webrtc HTTP/1.1\r\n")?;

    // When
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    let health = exchange(
        server.addr(),
        b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await?;

    // Then
    assert_eq!(status(&health)?, 200);
    drop(stream);
    tokio::time::timeout(Duration::from_secs(1), async {
        while server.metrics().snapshot().http_connections.get() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    server.shutdown().await?;
    Ok(())
}
