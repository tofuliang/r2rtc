use std::convert::Infallible;
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, oneshot, watch};
use tokio::task::JoinSet;

use crate::limits::{ConnectionCount, HTTP_READ_TIMEOUT, TaskCount};
use crate::metrics::Metrics;

use super::framing;
use super::health::health;
use super::viewer::stream_viewer;
use super::webrtc::{self, WebRtcAnswerer};

#[derive(Clone, Debug)]
/// Cloneable routing state for the fixed HTTP surface.
pub struct HttpService {
    answerer: Arc<dyn WebRtcAnswerer>,
    metrics: Arc<Metrics>,
}

impl HttpService {
    /// Creates routing state backed by one answer provider and metrics registry.
    #[must_use]
    pub const fn new(answerer: Arc<dyn WebRtcAnswerer>, metrics: Arc<Metrics>) -> Self {
        Self { answerer, metrics }
    }

    async fn route(
        &self,
        request: Request<Incoming>,
        candidate_ip: IpAddr,
    ) -> Response<Full<Bytes>> {
        match (request.method(), request.uri().path()) {
            (&Method::GET, "/healthz") if request.uri().query().is_none() => health(&self.metrics),
            (&Method::GET, "/stream.html") => stream_viewer(),
            (&Method::POST, "/api/webrtc") if request.uri().query().is_none() => {
                webrtc::handle(request, &self.answerer, &self.metrics, candidate_ip).await
            }
            (_, "/api/webrtc") if request.uri().query().is_some() => {
                response(StatusCode::NOT_FOUND, None, Bytes::new())
            }
            (_, "/api/webrtc" | "/healthz" | "/stream.html") => {
                response(StatusCode::METHOD_NOT_ALLOWED, None, Bytes::new())
            }
            (_, _) => response(StatusCode::NOT_FOUND, None, Bytes::new()),
        }
    }
}

/// Serves bounded HTTP/1 connections until the shutdown watch becomes true.
pub async fn serve(
    listener: TcpListener,
    service: HttpService,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()> {
    let mut connections = JoinSet::new();
    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                changed.map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "shutdown sender"))?;
            }
            accepted = listener.accept() => {
                let (stream, _peer) = accepted?;
                let candidate_ip = stream.local_addr()?.ip();
                let worker = ConnectionWorker::acquire(Arc::clone(&service.metrics));
                let connection_service = service.clone();
                match worker {
                    Ok(worker) => {
                        connections.spawn(serve_connection(stream, connection_service, candidate_ip, worker));
                    }
                    Err(()) => {
                        reject_connection(stream).await?;
                    }
                }
            }
            joined = connections.join_next(), if !connections.is_empty() => {
                if let Some(result) = joined {
                    let _connection_result = result.map_err(io::Error::other)?;
                }
            }
        }
    }
    connections.abort_all();
    while let Some(result) = connections.join_next().await {
        if let Err(error) = result
            && !error.is_cancelled()
        {
            return Err(io::Error::other(error));
        }
    }
    Ok(())
}

async fn serve_connection(
    stream: tokio::net::TcpStream,
    service: HttpService,
    candidate_ip: IpAddr,
    _worker: ConnectionWorker,
) -> io::Result<()> {
    let io = match framing::prepare(stream).await {
        Ok(io) => TokioIo::new(io),
        Err((error, stream)) => return framing::reject(stream, error).await,
    };
    let (started_tx, started_rx) = oneshot::channel();
    let started = Arc::new(Mutex::new(Some(started_tx)));
    let connection = http1::Builder::new().keep_alive(false).serve_connection(
        io,
        service_fn(move |request| {
            let service = service.clone();
            let started = Arc::clone(&started);
            async move {
                let sender = started.lock().await.take();
                if let Some(sender) = sender {
                    let _result = sender.send(());
                }
                Ok::<_, Infallible>(service.route(request, candidate_ip).await)
            }
        }),
    );
    tokio::pin!(connection);
    tokio::select! {
        result = &mut connection => result.map_err(io::Error::other),
        started = tokio::time::timeout(duration(HTTP_READ_TIMEOUT), started_rx) => {
            started
                .map_err(|_elapsed| io::Error::new(io::ErrorKind::TimedOut, "HTTP request timeout"))?
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "HTTP request task"))?;
            connection.await.map_err(io::Error::other)
        }
    }
}

async fn reject_connection(mut stream: tokio::net::TcpStream) -> io::Result<()> {
    const REJECTION: &[u8] =
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    tokio::time::timeout(duration(HTTP_READ_TIMEOUT), stream.write_all(REJECTION)).await??;
    Ok(())
}

pub(super) fn response(
    status: StatusCode,
    header: Option<(HeaderName, &'static str)>,
    body: Bytes,
) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    if let Some((name, value)) = header {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

#[derive(Debug)]
struct ConnectionWorker {
    metrics: Arc<Metrics>,
}

impl ConnectionWorker {
    fn acquire(metrics: Arc<Metrics>) -> Result<Self, ()> {
        metrics
            .http_connections
            .try_increment(ConnectionCount::new(1))
            .map_err(|_error| ())?;
        if metrics
            .application_tasks
            .try_increment(TaskCount::new(1))
            .is_err()
        {
            let _result = metrics
                .http_connections
                .try_decrement(ConnectionCount::new(1));
            return Err(());
        }
        Ok(Self { metrics })
    }
}

impl Drop for ConnectionWorker {
    fn drop(&mut self) {
        let _task_result = self
            .metrics
            .application_tasks
            .try_decrement(TaskCount::new(1));
        let _connection_result = self
            .metrics
            .http_connections
            .try_decrement(ConnectionCount::new(1));
    }
}

const fn duration(value: crate::limits::DurationMillis) -> Duration {
    Duration::from_millis(value.get())
}
