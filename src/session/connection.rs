use std::sync::Arc;

use tokio::sync::{oneshot, watch};

use crate::limits::{Generation, RetryCount, ViewerId};

use super::cancel::Cancellation;
use super::client::ViewerParts;
use super::operation;
use super::resources::{TaskLease, ViewerLease};
use super::runtime::{SupervisorRuntime, ViewerContext, run_owned, viewer_watcher};
use super::state::SupervisorState;
use super::supervisor::SupervisorError;

impl SupervisorRuntime {
    pub(super) fn connect(
        &mut self,
        reply: oneshot::Sender<Result<ViewerParts, SupervisorError>>,
    ) -> Result<(), SupervisorError> {
        if self.state == SupervisorState::Stopping {
            let _result = reply.send(Err(SupervisorError::ViewerConflict));
            return Ok(());
        }
        let setup = match ViewerSetup::prepare(Arc::clone(&self.metrics)) {
            Ok(setup) => setup,
            Err(error) => {
                let _result = reply.send(Err(error));
                return Ok(());
            }
        };
        match self.state {
            SupervisorState::Idle => self.connect_new(setup, reply),
            SupervisorState::IdleGrace => self.connect_idle_grace(setup, reply),
            SupervisorState::ReservingConsumer | SupervisorState::StartingIngress => {
                let generation = self.metrics.generation.value();
                let _viewer_id = setup.install(self, generation, reply)?;
                Ok(())
            }
            SupervisorState::NegotiatingEgress | SupervisorState::Active => {
                let generation = self.metrics.generation.value();
                let viewer_id = setup.install(self, generation, reply)?;
                self.spawn_negotiation(generation, viewer_id)
            }
            SupervisorState::Stopping => Ok(()),
        }
    }

    fn connect_new(
        &mut self,
        setup: ViewerSetup,
        reply: oneshot::Sender<Result<ViewerParts, SupervisorError>>,
    ) -> Result<(), SupervisorError> {
        let generation = self
            .metrics
            .generation
            .increment(Generation::new(1))
            .map_err(|_error| SupervisorError::TaskLimit)?;
        self.transition(SupervisorState::ReservingConsumer)?;
        let (phase_cancel, phase_rx) = watch::channel(false);
        self.phase_cancel = Some(phase_cancel);
        let _viewer_id = setup.install(self, generation, reply)?;
        self.transition(SupervisorState::StartingIngress)?;
        let lease = TaskLease::acquire(Arc::clone(&self.metrics))
            .map_err(|()| SupervisorError::TaskLimit)?;
        let cancellation = Cancellation::new(self.shutdown.clone(), phase_rx.clone(), phase_rx);
        self.tasks.spawn(run_owned(
            operation::start_ingress(
                Arc::clone(&self.backend),
                generation,
                RetryCount::new(0),
                None,
                cancellation,
            ),
            lease,
        ));
        Ok(())
    }

    fn connect_idle_grace(
        &mut self,
        setup: ViewerSetup,
        reply: oneshot::Sender<Result<ViewerParts, SupervisorError>>,
    ) -> Result<(), SupervisorError> {
        let healthy = self
            .upstream
            .as_ref()
            .is_some_and(super::backend::PeerHandle::is_healthy);
        if !healthy {
            self.cancel_idle_timer();
            self.transition(SupervisorState::Stopping)?;
            self.upstream = None;
            self.transition(SupervisorState::Idle)?;
            return self.connect_new(setup, reply);
        }
        self.transition(SupervisorState::ReservingConsumer)?;
        self.cancel_idle_timer();
        let generation = self.metrics.generation.value();
        let viewer_id = setup.install(self, generation, reply)?;
        self.transition(SupervisorState::NegotiatingEgress)?;
        self.spawn_negotiation(generation, viewer_id)
    }

    pub(super) fn spawn_negotiation(
        &mut self,
        generation: Generation,
        viewer_id: ViewerId,
    ) -> Result<(), SupervisorError> {
        let upstream = self.upstream.clone().ok_or(SupervisorError::Stopped)?;
        let viewer = self
            .viewers
            .get(&viewer_id)
            .ok_or(SupervisorError::Stopped)?;
        let cancellation = Cancellation::new(
            self.shutdown.clone(),
            viewer.phase_cancel.subscribe(),
            viewer.cancel.clone(),
        );
        let lease = TaskLease::acquire(Arc::clone(&self.metrics))
            .map_err(|()| SupervisorError::TaskLimit)?;
        self.tasks.spawn(run_owned(
            operation::negotiate_egress(
                Arc::clone(&self.backend),
                generation,
                viewer_id,
                upstream,
                cancellation,
            ),
            lease,
        ));
        Ok(())
    }

    fn next_viewer_id(&mut self) -> Result<ViewerId, SupervisorError> {
        self.next_viewer_id = self
            .next_viewer_id
            .checked_add(1)
            .ok_or(SupervisorError::TaskLimit)?;
        Ok(ViewerId::new(self.next_viewer_id))
    }
}

struct ViewerSetup {
    viewer_cancel: watch::Sender<bool>,
    viewer_rx: watch::Receiver<bool>,
    phase_cancel: watch::Sender<bool>,
    active_tx: oneshot::Sender<Result<Generation, SupervisorError>>,
    active: oneshot::Receiver<Result<Generation, SupervisorError>>,
    stopped_tx: oneshot::Sender<()>,
    stopped: oneshot::Receiver<()>,
    viewer_lease: ViewerLease,
    watcher_lease: TaskLease,
}

impl ViewerSetup {
    fn prepare(metrics: Arc<crate::metrics::Metrics>) -> Result<Self, SupervisorError> {
        let viewer_lease = ViewerLease::acquire(Arc::clone(&metrics))
            .map_err(|()| SupervisorError::ViewerConflict)?;
        let watcher_lease = TaskLease::acquire(metrics).map_err(|()| SupervisorError::TaskLimit)?;
        let (viewer_cancel, viewer_rx) = watch::channel(false);
        let (phase_cancel, _phase_rx) = watch::channel(false);
        let (active_tx, active) = oneshot::channel();
        let (stopped_tx, stopped) = oneshot::channel();
        Ok(Self {
            viewer_cancel,
            viewer_rx,
            phase_cancel,
            active_tx,
            active,
            stopped_tx,
            stopped,
            viewer_lease,
            watcher_lease,
        })
    }

    fn install(
        self,
        runtime: &mut SupervisorRuntime,
        generation: Generation,
        reply: oneshot::Sender<Result<ViewerParts, SupervisorError>>,
    ) -> Result<ViewerId, SupervisorError> {
        let viewer_id = runtime.next_viewer_id()?;
        runtime.tasks.spawn(viewer_watcher(
            generation,
            viewer_id,
            self.viewer_rx.clone(),
            runtime.shutdown.clone(),
            self.watcher_lease,
        ));
        runtime.viewers.insert(
            viewer_id,
            ViewerContext {
                generation,
                cancel: self.viewer_rx,
                phase_cancel: self.phase_cancel,
                active: Some(self.active_tx),
                stopped: Some(self.stopped_tx),
                egress: None,
                _lease: self.viewer_lease,
            },
        );
        let _result = reply.send(Ok(ViewerParts {
            generation,
            viewer_id,
            cancel: self.viewer_cancel,
            active: self.active,
            stopped: self.stopped,
        }));
        Ok(viewer_id)
    }
}
