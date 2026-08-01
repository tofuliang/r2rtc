#![forbid(unsafe_code)]
#![doc = "Adversarial framing contracts for the downstream HTTP boundary."]

#[path = "support/http_server.rs"]
#[allow(
    dead_code,
    reason = "shared HTTP support includes contract and limit-only helpers"
)]
#[doc = "Shared HTTP test support."]
pub mod http_server;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use http_server::{Behavior, FakeAnswerer, TestServer, exchange, status};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

const ANSWER: &str = "v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 125\r\n";

#[tokio::test]
async fn accepts_exact_and_chunked_body_at_limit() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let server = TestServer::start(FakeAnswerer::new(Behavior::Answer(ANSWER))).await?;
    let mut body = br#"{"type":"offer","sdp":"v=0\r\n"}"#.to_vec();
    body.resize(131_072, b' ');
    let exact_headers = format!(
        "POST /api/webrtc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let exact = [exact_headers.as_bytes(), &body].concat();
    let chunked_headers = b"POST /api/webrtc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
    let chunk_size = format!("{:x}\r\n", body.len());
    let chunked = [
        chunked_headers.as_slice(),
        chunk_size.as_bytes(),
        &body,
        b"\r\n0\r\n\r\n",
    ]
    .concat();

    // When
    let exact_response = exchange(server.addr(), &exact).await?;
    let chunked_response = exchange(server.addr(), &chunked).await?;

    // Then
    assert_eq!(status(&exact_response)?, 200);
    assert_eq!(status(&chunked_response)?, 200);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn rejects_transfer_encoding_with_content_length_before_allocation()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let calls = Arc::new(AtomicUsize::new(0));
    let server = TestServer::start(FakeAnswerer::new(Behavior::CountingAnswer {
        answer: ANSWER,
        calls: Arc::clone(&calls),
    }))
    .await?;
    let requests: [&[u8]; 3] = [
        b"POST /api/webrtc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\nConnection: close\r\n\r\n1\r\nx\r\n0\r\n\r\n",
        b"POST /api/webrtc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\ntransfer-encoding: chunked\r\ncontent-length: 1\r\nConnection: close\r\n\r\n1\r\nx\r\n0\r\n\r\n",
        b"POST /api/webrtc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\nTransfer-Encoding : chunked\r\nContent-Length : 1\r\nConnection: close\r\n\r\n1\r\nx\r\n0\r\n\r\n",
    ];

    // When / Then
    for request in requests {
        let response = exchange(server.addr(), request).await?;
        assert!(!(200..300).contains(&status(&response)?));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let snapshot = server.metrics().snapshot();
    assert_eq!(snapshot.active_viewers.get(), 0);
    assert_eq!(snapshot.negotiations.get(), 0);
    assert_eq!(snapshot.socket_count.get(), 0);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn rejects_bytes_after_declared_content_length_before_allocation()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let calls = Arc::new(AtomicUsize::new(0));
    let server = TestServer::start(FakeAnswerer::new(Behavior::CountingAnswer {
        answer: ANSWER,
        calls: Arc::clone(&calls),
    }))
    .await?;
    let request = b"POST /api/webrtc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\nContent-Length: 1\r\nConnection: close\r\n\r\nxTRAILING";

    // When
    let response = exchange(server.addr(), request).await?;

    // Then
    assert!(!(200..300).contains(&status(&response)?));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let snapshot = server.metrics().snapshot();
    assert_eq!(snapshot.active_viewers.get(), 0);
    assert_eq!(snapshot.negotiations.get(), 0);
    assert_eq!(snapshot.socket_count.get(), 0);
    let health = exchange(
        server.addr(),
        b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await?;
    assert_eq!(status(&health)?, 200);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn rejects_split_bytes_after_declared_content_length_before_allocation()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let calls = Arc::new(AtomicUsize::new(0));
    let server = TestServer::start(FakeAnswerer::new(Behavior::CountingAnswer {
        answer: ANSWER,
        calls: Arc::clone(&calls),
    }))
    .await?;
    let mut stream = TcpStream::connect(server.addr()).await?;
    stream
        .write_all(b"POST /api/webrtc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/sdp\r\nContent-Length: 1\r\nConnection: close\r\n\r\n")
        .await?;
    stream.write_all(b"x").await?;

    // When
    stream.write_all(b"TRAILING").await?;
    stream.shutdown().await?;
    let mut response = Vec::new();
    if let Err(error) = stream.read_to_end(&mut response).await
        && (error.kind() != std::io::ErrorKind::ConnectionReset || response.is_empty())
    {
        return Err(error.into());
    }

    // Then
    assert!(!(200..300).contains(&status(&response)?));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let snapshot = server.metrics().snapshot();
    assert_eq!(snapshot.active_viewers.get(), 0);
    assert_eq!(snapshot.negotiations.get(), 0);
    assert_eq!(snapshot.socket_count.get(), 0);
    server.shutdown().await?;
    Ok(())
}
