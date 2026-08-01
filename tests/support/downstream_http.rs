use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use r2rtc::metrics::Metrics;
use tokio::net::TcpStream;

#[derive(Debug)]
#[non_exhaustive]
/// Parsed HTTP response observed over a real loopback TCP connection.
pub struct HttpResponse {
    /// Numeric HTTP status.
    pub status: u16,
    /// Response content type when present.
    pub content_type: Option<String>,
    /// UTF-8 response body.
    pub body: String,
}

/// Posts one raw SDP offer to the fixed downstream route.
pub async fn post_sdp(address: SocketAddr, offer: &str) -> io::Result<HttpResponse> {
    post(address, "/api/webrtc", "application/sdp", offer).await
}

/// Posts one JSON-wrapped SDP offer to the fixed downstream route.
pub async fn post_json(address: SocketAddr, offer: &str) -> io::Result<HttpResponse> {
    let body = serde_json::json!({"type":"offer","sdp":offer}).to_string();
    post(address, "/api/webrtc", "application/json", &body).await
}

/// Posts one close-delimited HTTP request with the supplied target and body.
pub async fn post(
    address: SocketAddr,
    target: &str,
    content_type: &str,
    body: &str,
) -> io::Result<HttpResponse> {
    let request = format!(
        "POST {target} HTTP/1.1\r\nHost: localhost\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    exchange(address, request.as_bytes()).await
}

/// Exchanges one raw HTTP request with a loopback listener.
pub async fn exchange(address: SocketAddr, request: &[u8]) -> io::Result<HttpResponse> {
    let stream = TcpStream::connect(address).await?;
    let mut written = 0;
    while written < request.len() {
        stream.writable().await?;
        let remaining = request.get(written..).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "HTTP write offset invalid")
        })?;
        match stream.try_write(remaining) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "socket closed")),
            Ok(count) => {
                written = written.checked_add(count).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "HTTP write offset overflow")
                })?;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => break,
            Err(error) => return Err(error),
        }
    }
    let mut response = Vec::new();
    let mut buffer = [0_u8; 4_096];
    loop {
        stream.readable().await?;
        match stream.try_read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                let chunk = buffer.get(..count).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "HTTP read range invalid")
                })?;
                response.extend_from_slice(chunk);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error)
                if error.kind() == io::ErrorKind::ConnectionReset && !response.is_empty() =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
    }
    parse_response(&response)
}

/// Waits for all downstream and HTTP resource gauges to return to zero.
pub async fn wait_for_cleanup(metrics: &Metrics) -> io::Result<()> {
    wait_for_cleanup_for(metrics, Duration::from_secs(1)).await
}

/// Waits up to the supplied duration for every resource gauge to return to zero.
pub async fn wait_for_cleanup_for(metrics: &Metrics, timeout: Duration) -> io::Result<()> {
    let deadline = tokio::time::Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "cleanup deadline overflow"))?;
    loop {
        let snapshot = metrics.snapshot();
        if snapshot.socket_count.get() == 0
            && snapshot.application_tasks.get() == 0
            && snapshot.http_connections.get() == 0
            && snapshot.active_viewers.get() == 0
            && snapshot.negotiations.get() == 0
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "adapter cleanup timed out",
    ))
}

fn parse_response(bytes: &[u8]) -> io::Result<HttpResponse> {
    let split = bytes
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "HTTP headers missing"))?;
    let body_start = split
        .checked_add(4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "HTTP offset overflow"))?;
    let header_bytes = bytes
        .get(..split)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "HTTP header range invalid"))?;
    let headers = std::str::from_utf8(header_bytes).map_err(io::Error::other)?;
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "HTTP status missing"))?
        .parse()
        .map_err(io::Error::other)?;
    let content_type = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-type: ").map(ToOwned::to_owned));
    let body_bytes = bytes
        .get(body_start..)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "HTTP body range invalid"))?;
    let body = std::str::from_utf8(body_bytes)
        .map_err(io::Error::other)?
        .to_owned();
    Ok(HttpResponse {
        status,
        content_type,
        body,
    })
}
