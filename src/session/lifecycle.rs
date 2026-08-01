use crate::limits::{Generation, RETRY_LIMIT, RetryCount, ViewerId};

use super::backend::{PeerHandle, SessionFailure};
use super::operation::OperationOutcome;
use super::runtime::SupervisorRuntime;
use super::state::SupervisorState;
use super::supervisor::SupervisorError;
use super::trace::{TraceDetails, TraceKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CleanupOutcome {
    owned_task_failed: bool,
}

impl SupervisorRuntime {
    pub(super) async fn handle_outcome(
        &mut self,
        outcome: OperationOutcome,
    ) -> Result<(), SupervisorError> {
        match outcome {
            OperationOutcome::Ingress {
                generation,
                retry,
                result,
            } => self.ingress_finished(generation, retry, result).await,
            OperationOutcome::Negotiation {
                generation,
                viewer_id,
                result,
            } => {
                self.negotiation_finished(generation, viewer_id, result)
                    .await
            }
            OperationOutcome::ViewerGone {
                generation,
                viewer_id,
            } => self.viewer_gone(generation, viewer_id).await,
            OperationOutcome::IdleTimer {
                generation,
                timer,
                expired,
            } => self.idle_timer_finished(generation, timer, expired).await,
        }
    }

    pub(super) async fn handle_task_exit(
        &mut self,
        joined: Option<Result<OperationOutcome, tokio::task::JoinError>>,
    ) -> Result<(), SupervisorError> {
        if let Some(Ok(outcome)) = joined {
            self.handle_outcome(outcome).await
        } else {
            self.emit(TraceDetails::simple(TraceKind::OwnedTaskFailed));
            self.stop_session(SupervisorError::TaskJoin).await
        }
    }

    async fn ingress_finished(
        &mut self,
        generation: Generation,
        retry: RetryCount,
        result: Result<PeerHandle, SessionFailure>,
    ) -> Result<(), SupervisorError> {
        if generation != self.metrics.generation.value() || self.viewers.is_empty() {
            return Ok(());
        }
        let upstream = match result {
            Ok(upstream) => upstream,
            Err(SessionFailure::IngressUnavailable) if retry < RETRY_LIMIT => {
                return self.schedule_retry(generation, retry);
            }
            Err(SessionFailure::Cancelled) => return Ok(()),
            Err(error) => return self.stop_session(error.into()).await,
        };
        self.upstream = Some(upstream);
        self.transition(SupervisorState::NegotiatingEgress)?;
        let viewer_ids = self.viewers.keys().copied().collect::<Vec<_>>();
        for viewer_id in viewer_ids {
            self.spawn_negotiation(generation, viewer_id)?;
        }
        Ok(())
    }

    async fn negotiation_finished(
        &mut self,
        generation: Generation,
        viewer_id: ViewerId,
        result: Option<super::backend::NegotiationResult>,
    ) -> Result<(), SupervisorError> {
        let matches = self
            .viewers
            .get(&viewer_id)
            .is_some_and(|viewer| viewer.generation == generation);
        if !matches {
            return Ok(());
        }
        let Some(result) = result else {
            return Ok(());
        };
        let (_upstream, egress) = result.into_parts();
        match egress {
            Ok(egress) => {
                let viewer = self
                    .viewers
                    .get_mut(&viewer_id)
                    .ok_or(SupervisorError::Stopped)?;
                viewer.egress = Some(egress);
                if let Some(active) = viewer.active.take() {
                    let _result = active.send(Ok(generation));
                }
                if self.state == SupervisorState::NegotiatingEgress {
                    self.transition(SupervisorState::Active)?;
                }
                Ok(())
            }
            Err(error) => self.fail_viewer(viewer_id, error.into()).await,
        }
    }

    async fn viewer_gone(
        &mut self,
        generation: Generation,
        viewer_id: ViewerId,
    ) -> Result<(), SupervisorError> {
        let matches = self
            .viewers
            .get(&viewer_id)
            .is_some_and(|viewer| viewer.generation == generation);
        if !matches {
            return Ok(());
        }
        self.remove_viewer(viewer_id, None);
        if !self.viewers.is_empty() {
            return Ok(());
        }
        if self.upstream.is_some() {
            self.enter_idle_grace(generation)
        } else {
            self.stop_session(SessionFailure::Cancelled.into()).await
        }
    }

    async fn fail_viewer(
        &mut self,
        viewer_id: ViewerId,
        failure: SupervisorError,
    ) -> Result<(), SupervisorError> {
        self.remove_viewer(viewer_id, Some(duplicate_failure(&failure)));
        if !self.viewers.is_empty() {
            return Ok(());
        }
        let generation = self.metrics.generation.value();
        if self.upstream.is_some() {
            self.enter_idle_grace(generation)
        } else {
            self.stop_session(failure).await
        }
    }

    fn remove_viewer(&mut self, viewer_id: ViewerId, failure: Option<SupervisorError>) {
        if let Some(mut viewer) = self.viewers.remove(&viewer_id) {
            let _result = viewer.phase_cancel.send(true);
            if let Some(active) = viewer.active.take()
                && let Some(failure) = failure
            {
                let _result = active.send(Err(failure));
            }
            if let Some(stopped) = viewer.stopped.take() {
                let _result = stopped.send(());
            }
        }
    }

    pub(super) async fn stop_session(
        &mut self,
        failure: SupervisorError,
    ) -> Result<(), SupervisorError> {
        let _outcome = self.cleanup_session(failure).await?;
        Ok(())
    }

    async fn cleanup_session(
        &mut self,
        failure: SupervisorError,
    ) -> Result<CleanupOutcome, SupervisorError> {
        self.cancel_idle_timer();
        if self.state != SupervisorState::Stopping {
            self.transition(SupervisorState::Stopping)?;
        }
        if let Some(cancel) = self.phase_cancel.take() {
            let _result = cancel.send(true);
        }
        self.tasks.abort_all();
        let child_task_failed = self.join_children().await;
        let upstream_task_failed = if let Some(upstream) = self.upstream.take() {
            upstream.stop().await.is_err()
        } else {
            false
        };
        let owned_task_failed = child_task_failed || upstream_task_failed;
        let terminal_failure = if owned_task_failed {
            SupervisorError::TaskJoin
        } else {
            failure
        };
        let viewer_ids = self.viewers.keys().copied().collect::<Vec<_>>();
        for viewer_id in viewer_ids {
            self.remove_viewer(viewer_id, Some(duplicate_failure(&terminal_failure)));
        }
        self.transition(SupervisorState::Idle)?;
        self.emit(TraceDetails::simple(TraceKind::CleanupComplete));
        Ok(CleanupOutcome { owned_task_failed })
    }

    pub(super) async fn stop_all(&mut self) -> Result<(), SupervisorError> {
        self.emit(TraceDetails::simple(TraceKind::ShutdownStarted));
        self.commands.close();
        while self.commands.try_recv().is_ok() {}
        if self.state == SupervisorState::Idle {
            self.tasks.abort_all();
            if self.join_children().await {
                return Err(SupervisorError::TaskJoin);
            }
        } else {
            let outcome = self
                .cleanup_session(SessionFailure::Cancelled.into())
                .await?;
            if outcome.owned_task_failed {
                return Err(SupervisorError::TaskJoin);
            }
        }
        Ok(())
    }

    async fn join_children(&mut self) -> bool {
        let mut owned_task_failed = false;
        while let Some(joined) = self.tasks.join_next().await {
            if let Err(error) = joined
                && !error.is_cancelled()
            {
                owned_task_failed = true;
                self.emit(TraceDetails::simple(TraceKind::OwnedTaskFailed));
            }
        }
        owned_task_failed
    }

    pub(super) fn transition(&mut self, next: SupervisorState) -> Result<(), SupervisorError> {
        if !self.state.permits(next) {
            return Err(SupervisorError::InvalidTransition);
        }
        self.state = next;
        self.metrics.set_state(next.gateway());
        self.trace.emit(
            &self.metrics,
            self.current_generation(),
            TraceDetails::transition(),
        );
        Ok(())
    }

    pub(super) fn current_generation(&self) -> Generation {
        self.metrics.generation.value()
    }

    pub(super) fn phase_receiver(
        &self,
    ) -> Result<tokio::sync::watch::Receiver<bool>, SupervisorError> {
        self.phase_cancel
            .as_ref()
            .map(tokio::sync::watch::Sender::subscribe)
            .ok_or(SupervisorError::Stopped)
    }

    pub(super) fn emit(&self, details: TraceDetails) {
        self.trace
            .emit(&self.metrics, self.current_generation(), details);
    }
}

fn duplicate_failure(failure: &SupervisorError) -> SupervisorError {
    match failure {
        SupervisorError::ViewerConflict => SupervisorError::ViewerConflict,
        SupervisorError::QueueFull => SupervisorError::QueueFull,
        SupervisorError::Stopped => SupervisorError::Stopped,
        SupervisorError::Session(error) => SupervisorError::Session(*error),
        SupervisorError::TaskLimit => SupervisorError::TaskLimit,
        SupervisorError::InvalidTransition => SupervisorError::InvalidTransition,
        SupervisorError::TaskJoin => SupervisorError::TaskJoin,
        SupervisorError::ShutdownTimeout => SupervisorError::ShutdownTimeout,
        SupervisorError::ResponseDropped => SupervisorError::ResponseDropped,
        SupervisorError::ActivationAlreadyObserved => SupervisorError::ActivationAlreadyObserved,
        SupervisorError::Signal(error) => {
            SupervisorError::Signal(std::io::Error::new(error.kind(), error.to_string()))
        }
    }
}
