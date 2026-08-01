use std::sync::Arc;

use tokio::sync::{mpsc, oneshot, watch};

use crate::limits::{Generation, ViewerId};
use crate::metrics::Metrics;

use super::resources::QueueLease;
use super::supervisor::SupervisorError;

/// Cloneable producer for the bounded supervisor command queue.
#[derive(Clone, Debug)]
pub struct SupervisorClient {
    commands: mpsc::Sender<CommandEnvelope>,
    metrics: Arc<Metrics>,
}

impl SupervisorClient {
    pub(super) const fn new(
        commands: mpsc::Sender<CommandEnvelope>,
        metrics: Arc<Metrics>,
    ) -> Self {
        Self { commands, metrics }
    }

    /// Enqueues one reservation request without waiting for the actor.
    pub fn begin_connect(&self) -> Result<ConnectRequest, SupervisorError> {
        let (reply, response) = oneshot::channel();
        self.send(Command::Connect { reply })?;
        Ok(ConnectRequest { response })
    }

    /// Atomically reserves one viewer slot before backend work starts.
    pub async fn connect(&self) -> Result<ViewerSession, SupervisorError> {
        self.begin_connect()?.wait().await
    }

    fn send(&self, command: Command) -> Result<(), SupervisorError> {
        let queue_lease = QueueLease::acquire(Arc::clone(&self.metrics))
            .map_err(|()| SupervisorError::QueueFull)?;
        let envelope = CommandEnvelope {
            command,
            _queue_lease: queue_lease,
        };
        self.commands
            .try_send(envelope)
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_envelope) => SupervisorError::QueueFull,
                mpsc::error::TrySendError::Closed(_envelope) => SupervisorError::Stopped,
            })
    }
}

/// Pending response for a synchronously enqueued reservation command.
#[derive(Debug)]
pub struct ConnectRequest {
    response: oneshot::Receiver<Result<ViewerParts, SupervisorError>>,
}

impl ConnectRequest {
    /// Waits for the actor to accept or reject the reservation.
    pub async fn wait(self) -> Result<ViewerSession, SupervisorError> {
        let parts = self
            .response
            .await
            .map_err(|_error| SupervisorError::ResponseDropped)??;
        Ok(ViewerSession::new(parts))
    }
}

/// Reservation token whose drop synchronously cancels the viewer subtree.
#[derive(Debug)]
pub struct ViewerSession {
    generation: Generation,
    viewer_id: ViewerId,
    cancel: watch::Sender<bool>,
    active: Option<oneshot::Receiver<Result<Generation, SupervisorError>>>,
    stopped: Option<oneshot::Receiver<()>>,
}

impl ViewerSession {
    fn new(parts: ViewerParts) -> Self {
        Self {
            generation: parts.generation,
            viewer_id: parts.viewer_id,
            cancel: parts.cancel,
            active: Some(parts.active),
            stopped: Some(parts.stopped),
        }
    }

    /// Returns the reserved upstream generation.
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Returns this viewer's identity within the shared ingress generation.
    pub const fn viewer_id(&self) -> ViewerId {
        self.viewer_id
    }

    /// Waits for activation or a typed startup failure.
    pub async fn wait_active(&mut self) -> Result<Generation, SupervisorError> {
        let active = self
            .active
            .take()
            .ok_or(SupervisorError::ActivationAlreadyObserved)?;
        active
            .await
            .map_err(|_error| SupervisorError::ResponseDropped)?
    }

    /// Cancels this viewer and waits for deterministic cleanup.
    pub async fn disconnect(mut self) -> Result<(), SupervisorError> {
        let _result = self.cancel.send(true);
        let stopped = self.stopped.take().ok_or(SupervisorError::Stopped)?;
        stopped
            .await
            .map_err(|_error| SupervisorError::ResponseDropped)
    }
}

impl Drop for ViewerSession {
    fn drop(&mut self) {
        let _result = self.cancel.send(true);
    }
}

#[derive(Debug)]
pub(super) enum Command {
    Connect {
        reply: oneshot::Sender<Result<ViewerParts, SupervisorError>>,
    },
}

#[derive(Debug)]
pub(super) struct CommandEnvelope {
    pub(super) command: Command,
    _queue_lease: QueueLease,
}

#[derive(Debug)]
pub(super) struct ViewerParts {
    pub(super) generation: Generation,
    pub(super) viewer_id: ViewerId,
    pub(super) cancel: watch::Sender<bool>,
    pub(super) active: oneshot::Receiver<Result<Generation, SupervisorError>>,
    pub(super) stopped: oneshot::Receiver<()>,
}
