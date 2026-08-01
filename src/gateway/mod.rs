//! On-demand gateway process assembly.

mod backend;
mod config;
mod ingress_hub;
mod media;

use std::net::SocketAddr;
use std::sync::Arc;

use thiserror::Error;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::http::{DownstreamAdapter, DownstreamShutdownError, HttpService, WebRtcAnswerer};
use crate::metrics::Metrics;
use crate::session::{SessionSupervisor, SupervisorError, TraceEvent};

use backend::{GatewayBackend, SourceRegistry};
pub use config::{GatewayConfig, GatewayConfigError};
use media::GatewayMediaSink;

/// Running HTTP, session, and media owners for one `CamApp` stream.
#[derive(Debug)]
pub struct Gateway {
    address: SocketAddr,
    metrics: Arc<Metrics>,
    supervisor: Option<SessionSupervisor>,
    downstream: Arc<DownstreamAdapter>,
    http_shutdown: watch::Sender<bool>,
    http_task: Option<JoinHandle<std::io::Result<()>>>,
}

impl Gateway {
    /// Binds the configured listener without preconnecting to the printer.
    pub async fn bind(config: GatewayConfig) -> Result<Self, GatewayError> {
        let listener = tokio::net::TcpListener::bind(config.listen()).await?;
        let address = listener.local_addr()?;
        let metrics = Arc::new(Metrics::new());
        let registry = Arc::new(SourceRegistry::new());
        let backend = Arc::new(GatewayBackend::new(
            config.ingress().clone(),
            Arc::clone(&metrics),
            Arc::clone(&registry),
        ));
        let supervisor = SessionSupervisor::spawn(Arc::clone(&metrics), backend)?;
        let media = Arc::new(GatewayMediaSink::new(supervisor.client(), registry));
        let downstream = Arc::new(DownstreamAdapter::new_supervised(
            media,
            Arc::clone(&metrics),
        ));
        let concrete_answerer = Arc::clone(&downstream);
        let answerer: Arc<dyn WebRtcAnswerer> = concrete_answerer;
        let service = HttpService::new(answerer, Arc::clone(&metrics));
        let (http_shutdown, shutdown_rx) = watch::channel(false);
        let http_task = tokio::spawn(crate::http::serve(listener, service, shutdown_rx));
        Ok(Self {
            address,
            metrics,
            supervisor: Some(supervisor),
            downstream,
            http_shutdown,
            http_task: Some(http_task),
        })
    }

    /// Returns the bound listener address.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// Returns the shared health registry.
    #[must_use]
    pub const fn metrics(&self) -> &Arc<Metrics> {
        &self.metrics
    }

    /// Subscribes to the supervisor's bounded lifecycle trace.
    pub fn subscribe(&self) -> broadcast::Receiver<TraceEvent> {
        self.supervisor
            .as_ref()
            .map_or_else(closed_trace, SessionSupervisor::subscribe)
    }

    /// Waits for SIGTERM or Ctrl-C and joins every owned task.
    pub async fn shutdown_on_signal(self) -> Result<(), GatewayError> {
        crate::session::shutdown_signal()
            .await
            .map_err(SupervisorError::Signal)?;
        self.shutdown().await
    }

    /// Stops HTTP acceptance, downstream workers, and the session supervisor in order.
    pub async fn shutdown(mut self) -> Result<(), GatewayError> {
        let _result = self.http_shutdown.send(true);
        if let Some(http_task) = self.http_task.take() {
            http_task.await.map_err(GatewayError::HttpJoin)??;
        }
        self.downstream.shutdown().await?;
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.shutdown().await?;
        }
        Ok(())
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _result = self.http_shutdown.send(true);
        if let Some(task) = self.http_task.take() {
            task.abort();
        }
    }
}

/// Failure while constructing or joining the gateway assembly.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GatewayError {
    /// The HTTP listener could not be bound or served.
    #[error("gateway HTTP I/O failed")]
    Http(#[from] std::io::Error),
    /// The HTTP owner task failed to join.
    #[error("gateway HTTP task join failed")]
    HttpJoin(#[source] tokio::task::JoinError),
    /// The session supervisor rejected or failed lifecycle work.
    #[error(transparent)]
    Supervisor(#[from] SupervisorError),
    /// A downstream worker failed to join.
    #[error(transparent)]
    Downstream(#[from] DownstreamShutdownError),
}

fn closed_trace() -> broadcast::Receiver<TraceEvent> {
    let (_sender, receiver) = broadcast::channel(1);
    receiver
}
