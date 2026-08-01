use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinHandle;

use crate::limits::{GRACEFUL_SHUTDOWN_TIMEOUT, SUPERVISOR_QUEUE_MESSAGE_LIMIT};
use crate::metrics::Metrics;

use super::backend::{SessionBackend, SessionFailure};
use super::client::SupervisorClient;
use super::resources::TaskLease;
use super::runtime::SupervisorRuntime;
use super::trace::{TraceEmitter, TraceEvent};

/// Failure returned by the bounded supervisor surface.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SupervisorError {
    /// The single viewer slot is already owned.
    #[error("viewer slot is already reserved")]
    ViewerConflict,
    /// The bounded command queue has no free capacity.
    #[error("supervisor command queue is full")]
    QueueFull,
    /// The supervisor is no longer accepting commands.
    #[error("supervisor stopped")]
    Stopped,
    /// A lifecycle phase failed.
    #[error(transparent)]
    Session(#[from] SessionFailure),
    /// A plan-fixed task capacity rejected startup.
    #[error("application task limit reached")]
    TaskLimit,
    /// An internal state transition violated the exhaustive graph.
    #[error("invalid lifecycle transition")]
    InvalidTransition,
    /// An owned task failed while being joined.
    #[error("owned task join failed")]
    TaskJoin,
    /// Joined shutdown exceeded the three-second budget.
    #[error("supervisor shutdown timed out")]
    ShutdownTimeout,
    /// A one-shot lifecycle response was dropped.
    #[error("supervisor response dropped")]
    ResponseDropped,
    /// The viewer activation result was already consumed.
    #[error("viewer activation was already observed")]
    ActivationAlreadyObserved,
    /// Installing or receiving the process shutdown signal failed.
    #[error("shutdown signal failed")]
    Signal(#[source] std::io::Error),
}

/// Running single-owner supervisor and its owned application task.
#[derive(Debug)]
pub struct SessionSupervisor {
    client: SupervisorClient,
    shutdown: watch::Sender<bool>,
    metrics: Arc<Metrics>,
    trace: TraceEmitter,
    task: Option<JoinHandle<Result<(), SupervisorError>>>,
}

impl SessionSupervisor {
    /// Starts the supervisor on the current Tokio runtime.
    pub fn spawn(
        metrics: Arc<Metrics>,
        backend: Arc<dyn SessionBackend>,
    ) -> Result<Self, SupervisorError> {
        let capacity = usize::try_from(SUPERVISOR_QUEUE_MESSAGE_LIMIT.get())
            .map_err(|_error| SupervisorError::QueueFull)?;
        let task_lease =
            TaskLease::acquire(Arc::clone(&metrics)).map_err(|()| SupervisorError::TaskLimit)?;
        let (commands, receiver) = mpsc::channel(capacity);
        let (shutdown, shutdown_rx) = watch::channel(false);
        let trace = TraceEmitter::channel();
        let client = SupervisorClient::new(commands, Arc::clone(&metrics));
        let runtime = SupervisorRuntime::new(
            Arc::clone(&metrics),
            backend,
            receiver,
            shutdown_rx,
            trace.clone(),
        );
        let task = tokio::spawn(runtime.run(task_lease));
        Ok(Self {
            client,
            shutdown,
            metrics,
            trace,
            task: Some(task),
        })
    }

    /// Returns a cloneable bounded command client.
    pub fn client(&self) -> SupervisorClient {
        self.client.clone()
    }

    /// Subscribes to the bounded machine-readable lifecycle trace.
    pub fn subscribe(&self) -> broadcast::Receiver<TraceEvent> {
        self.trace.subscribe()
    }

    /// Cancels every owned phase and joins the supervisor within three seconds.
    pub async fn shutdown(mut self) -> Result<(), SupervisorError> {
        let _result = self.shutdown.send(true);
        let mut task = self.task.take().ok_or(SupervisorError::Stopped)?;
        match tokio::time::timeout(shutdown_duration(), &mut task).await {
            Ok(joined) => {
                let result = joined.map_err(|_error| SupervisorError::TaskJoin)?;
                self.trace.emit(
                    &self.metrics,
                    self.metrics.generation.value(),
                    super::trace::TraceDetails::simple(super::trace::TraceKind::ShutdownComplete),
                );
                result
            }
            Err(_elapsed) => {
                task.abort();
                let _joined = task.await;
                Err(SupervisorError::ShutdownTimeout)
            }
        }
    }

    /// Waits for SIGTERM or Ctrl-C, then performs the joined shutdown path.
    pub async fn shutdown_on_signal(self) -> Result<(), SupervisorError> {
        super::shutdown_signal()
            .await
            .map_err(SupervisorError::Signal)?;
        self.shutdown().await
    }
}

impl Drop for SessionSupervisor {
    fn drop(&mut self) {
        let _result = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

const fn shutdown_duration() -> Duration {
    Duration::from_millis(GRACEFUL_SHUTDOWN_TIMEOUT.get())
}
