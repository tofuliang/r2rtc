use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use r2rtc::http::{
    AnswerError, AnswerFuture, AnswerSdp, HttpService, OfferSdp, WebRtcAnswerer, serve,
};
use r2rtc::metrics::Metrics;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinHandle;

#[derive(Debug)]
#[non_exhaustive]
/// Scripted answer behavior for the shared HTTP test server.
pub enum Behavior {
    /// Returns the supplied SDP answer.
    Answer(&'static str),
    /// Returns an SDP answer and counts invocations.
    CountingAnswer {
        /// SDP answer body.
        answer: &'static str,
        /// Shared invocation counter.
        calls: Arc<AtomicUsize>,
    },
    /// Returns the supplied typed answer error.
    Error(AnswerError),
    /// Never completes the answer future.
    Pending,
    /// Signals entry and waits for release before answering.
    Gated {
        /// Entry notification channel.
        entered: mpsc::Sender<()>,
        /// Completion gate.
        release: Arc<Semaphore>,
    },
}

#[derive(Debug)]
/// Scripted WebRTC answerer used by HTTP integration tests.
pub struct FakeAnswerer {
    behavior: Behavior,
}

impl FakeAnswerer {
    /// Creates an answerer with one scripted behavior.
    pub const fn new(behavior: Behavior) -> Self {
        Self { behavior }
    }
}

impl WebRtcAnswerer for FakeAnswerer {
    fn answer<'a>(&'a self, _offer: &'a OfferSdp) -> AnswerFuture<'a> {
        Box::pin(async move {
            match &self.behavior {
                Behavior::Answer(answer) => Ok(AnswerSdp::new((*answer).to_owned())?),
                Behavior::CountingAnswer { answer, calls } => {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(AnswerSdp::new((*answer).to_owned())?)
                }
                Behavior::Error(error) => Err(*error),
                Behavior::Pending => std::future::pending().await,
                Behavior::Gated { entered, release } => {
                    entered
                        .send(())
                        .await
                        .map_err(|_| AnswerError::UpstreamProtocol)?;
                    release
                        .acquire()
                        .await
                        .map_err(|_| AnswerError::UpstreamProtocol)?
                        .forget();
                    Ok(AnswerSdp::new("answer".to_owned())?)
                }
            }
        })
    }
}

#[derive(Debug)]
/// Running loopback HTTP server owned by one integration test.
pub struct TestServer {
    addr: SocketAddr,
    metrics: Arc<Metrics>,
    shutdown: watch::Sender<bool>,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl TestServer {
    /// Starts a loopback server with the supplied answerer.
    pub async fn start(answerer: FakeAnswerer) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let metrics = Arc::new(Metrics::new());
        let service = HttpService::new(Arc::new(answerer), Arc::clone(&metrics));
        let (shutdown, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(serve(listener, service, shutdown_rx));
        Ok(Self {
            addr,
            metrics,
            shutdown,
            task: Some(task),
        })
    }

    /// Returns the bound loopback address.
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the server metrics registry.
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    /// Requests shutdown and waits for the server task.
    pub async fn shutdown(mut self) -> io::Result<()> {
        self.shutdown
            .send(true)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "HTTP server stopped"))?;
        let task = self
            .task
            .take()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "HTTP task missing"))?;
        task.await.map_err(io::Error::other)??;
        Ok(())
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _result = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Exchanges one raw HTTP request with a loopback server.
pub async fn exchange(addr: SocketAddr, request: &[u8]) -> io::Result<Vec<u8>> {
    let stream = TcpStream::connect(addr).await?;
    let mut written = 0;
    while written < request.len() {
        stream.writable().await?;
        match stream.try_write(request.get(written..).unwrap_or_default()) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "socket closed")),
            Ok(count) => written = written.saturating_add(count),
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
            Ok(0) => return Ok(response),
            Ok(count) => response.extend_from_slice(buffer.get(..count).unwrap_or_default()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error)
                if error.kind() == io::ErrorKind::ConnectionReset && !response.is_empty() =>
            {
                return Ok(response);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Builds a close-delimited HTTP/1.1 request.
pub fn request(method: &str, target: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let headers = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    [headers.as_bytes(), body].concat()
}

/// Parses the status code from a raw HTTP response.
pub fn status(response: &[u8]) -> io::Result<u16> {
    let line = std::str::from_utf8(response)
        .map_err(io::Error::other)?
        .lines()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing status line"))?;
    line.split_ascii_whitespace()
        .nth(1)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing status"))?
        .parse()
        .map_err(io::Error::other)
}

/// Returns the body slice from a raw HTTP response.
pub fn body(response: &[u8]) -> &[u8] {
    response
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .and_then(|position| response.get(position.saturating_add(4)..))
        .unwrap_or_default()
}
