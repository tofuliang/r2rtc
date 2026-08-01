use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use crate::limits::{Generation, ViewerId};
use crate::metrics::Metrics;

use super::backend::{PeerHandle, SessionBackend};
use super::client::{Command, CommandEnvelope};
use super::operation::OperationOutcome;
use super::resources::{TaskLease, ViewerLease};
use super::state::SupervisorState;
use super::supervisor::SupervisorError;
use super::trace::IdleTimerId;
use super::trace::TraceEmitter;

pub(super) struct SupervisorRuntime {
    pub(super) metrics: Arc<Metrics>,
    pub(super) backend: Arc<dyn SessionBackend>,
    pub(super) commands: mpsc::Receiver<CommandEnvelope>,
    pub(super) shutdown: watch::Receiver<bool>,
    pub(super) state: SupervisorState,
    pub(super) phase_cancel: Option<watch::Sender<bool>>,
    pub(super) viewers: BTreeMap<ViewerId, ViewerContext>,
    pub(super) upstream: Option<PeerHandle>,
    pub(super) tasks: JoinSet<OperationOutcome>,
    pub(super) trace: TraceEmitter,
    pub(super) idle_timer: Option<IdleTimerOwner>,
    pub(super) next_timer_id: u64,
    pub(super) next_viewer_id: u64,
}

impl std::fmt::Debug for SupervisorRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SupervisorRuntime")
            .field("state", &self.state)
            .field("tasks", &self.tasks.len())
            .finish_non_exhaustive()
    }
}

impl SupervisorRuntime {
    pub(super) fn new(
        metrics: Arc<Metrics>,
        backend: Arc<dyn SessionBackend>,
        commands: mpsc::Receiver<CommandEnvelope>,
        shutdown: watch::Receiver<bool>,
        trace: TraceEmitter,
    ) -> Self {
        Self {
            metrics,
            backend,
            commands,
            shutdown,
            state: SupervisorState::Idle,
            phase_cancel: None,
            viewers: BTreeMap::new(),
            upstream: None,
            tasks: JoinSet::new(),
            trace,
            idle_timer: None,
            next_timer_id: 0,
            next_viewer_id: 0,
        }
    }

    pub(super) async fn run(mut self, _supervisor_task: TaskLease) -> Result<(), SupervisorError> {
        loop {
            if *self.shutdown.borrow() {
                return self.stop_all().await;
            }
            tokio::select! {
                biased;
                changed = self.shutdown.changed() => {
                    changed.map_err(|_error| SupervisorError::Stopped)?;
                }
                joined = self.tasks.join_next(), if !self.tasks.is_empty() => {
                    self.handle_task_exit(joined).await?;
                }
                command = self.commands.recv() => match command {
                    Some(envelope) => self.handle_command(envelope)?,
                    None => return self.stop_all().await,
                }
            }
        }
    }

    fn handle_command(&mut self, envelope: CommandEnvelope) -> Result<(), SupervisorError> {
        let CommandEnvelope { command, .. } = envelope;
        match command {
            Command::Connect { reply } => self.connect(reply),
        }
    }
}

#[derive(Debug)]
pub(super) struct ViewerContext {
    pub(super) generation: Generation,
    pub(super) cancel: watch::Receiver<bool>,
    pub(super) phase_cancel: watch::Sender<bool>,
    pub(super) active: Option<oneshot::Sender<Result<Generation, SupervisorError>>>,
    pub(super) stopped: Option<oneshot::Sender<()>>,
    pub(super) egress: Option<PeerHandle>,
    pub(super) _lease: ViewerLease,
}

#[derive(Debug)]
pub(super) struct IdleTimerOwner {
    pub(super) id: IdleTimerId,
    pub(super) cancel: watch::Sender<bool>,
}

pub(super) async fn viewer_watcher(
    generation: Generation,
    viewer_id: ViewerId,
    mut viewer: watch::Receiver<bool>,
    mut shutdown: watch::Receiver<bool>,
    _lease: TaskLease,
) -> OperationOutcome {
    tokio::select! {
        _ = viewer.wait_for(|cancelled| *cancelled) => {}
        _ = shutdown.wait_for(|cancelled| *cancelled) => {}
    }
    OperationOutcome::ViewerGone {
        generation,
        viewer_id,
    }
}

pub(super) async fn run_owned(
    operation: impl Future<Output = OperationOutcome>,
    _lease: TaskLease,
) -> OperationOutcome {
    operation.await
}
