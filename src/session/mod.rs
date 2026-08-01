//! Single-owner session lifecycle supervision.

mod backend;
mod cancel;
mod client;
mod connection;
mod lifecycle;
#[cfg(test)]
mod lifecycle_tests;
mod operation;
mod resources;
mod retry_idle;
mod runtime;
mod state;
mod supervisor;
mod trace;

pub use backend::{
    BackendFuture, NegotiationResult, OperationContext, PeerHandle, PeerStopError, SessionBackend,
    SessionFailure, SessionPeer,
};
pub use client::{ConnectRequest, SupervisorClient, ViewerSession};
pub use resources::SocketLease;

pub(crate) fn acquire_task_lease(
    metrics: std::sync::Arc<crate::metrics::Metrics>,
) -> Result<impl Send + 'static, ()> {
    resources::TaskLease::acquire(metrics)
}
pub use supervisor::{SessionSupervisor, SupervisorError};
pub use trace::{IdleTimerId, TraceEvent, TraceKind};

pub(crate) async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            signal = terminate.recv() => signal.map_or_else(
                || Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "SIGTERM stream closed",
                )),
                |()| Ok(()),
            ),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await
    }
}
