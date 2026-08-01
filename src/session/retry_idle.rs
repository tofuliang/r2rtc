use std::sync::Arc;

use tokio::sync::watch;

use crate::limits::{DurationMillis, Generation, IDLE_GRACE, RETRY_DELAYS, RetryCount};

use super::cancel::Cancellation;
use super::operation;
use super::resources::TaskLease;
use super::runtime::{IdleTimerOwner, SupervisorRuntime, run_owned};
use super::state::SupervisorState;
use super::supervisor::SupervisorError;
use super::trace::{IdleTimerId, TraceDetails, TraceKind};

impl SupervisorRuntime {
    pub(super) fn schedule_retry(
        &mut self,
        generation: Generation,
        retry: RetryCount,
    ) -> Result<(), SupervisorError> {
        let next = retry
            .get()
            .checked_add(1)
            .map(RetryCount::new)
            .ok_or(SupervisorError::TaskLimit)?;
        let delay = retry_delay(next).ok_or(SupervisorError::TaskLimit)?;
        self.emit(TraceDetails {
            kind: TraceKind::RetryScheduled,
            retry: Some(next),
            timer: None,
            delay_millis: Some(delay),
        });
        let lease = TaskLease::acquire(Arc::clone(&self.metrics))
            .map_err(|()| SupervisorError::TaskLimit)?;
        let cancellation = Cancellation::new(
            self.shutdown.clone(),
            self.phase_receiver()?,
            self.phase_receiver()?,
        );
        self.tasks.spawn(run_owned(
            operation::start_ingress(
                Arc::clone(&self.backend),
                generation,
                next,
                Some(delay),
                cancellation,
            ),
            lease,
        ));
        Ok(())
    }

    pub(super) fn enter_idle_grace(
        &mut self,
        generation: Generation,
    ) -> Result<(), SupervisorError> {
        if let Some(cancel) = self.phase_cancel.take() {
            let _result = cancel.send(true);
        }
        self.transition(SupervisorState::IdleGrace)?;
        self.start_idle_timer(generation)
    }

    fn start_idle_timer(&mut self, generation: Generation) -> Result<(), SupervisorError> {
        self.next_timer_id = self
            .next_timer_id
            .checked_add(1)
            .ok_or(SupervisorError::TaskLimit)?;
        let timer = IdleTimerId::new(self.next_timer_id);
        let (cancel, cancel_rx) = watch::channel(false);
        let lease = TaskLease::acquire(Arc::clone(&self.metrics))
            .map_err(|()| SupervisorError::TaskLimit)?;
        self.tasks.spawn(run_owned(
            operation::idle_timer(
                generation,
                timer,
                cancel_rx,
                self.shutdown.clone(),
                IDLE_GRACE,
            ),
            lease,
        ));
        self.idle_timer = Some(IdleTimerOwner { id: timer, cancel });
        self.emit(TraceDetails {
            kind: TraceKind::IdleTimerStarted,
            retry: None,
            timer: Some(timer),
            delay_millis: Some(IDLE_GRACE),
        });
        Ok(())
    }

    pub(super) fn cancel_idle_timer(&mut self) {
        if let Some(timer) = self.idle_timer.take() {
            let _result = timer.cancel.send(true);
            self.emit(TraceDetails {
                kind: TraceKind::IdleTimerCancelled,
                retry: None,
                timer: Some(timer.id),
                delay_millis: None,
            });
        }
    }

    pub(super) async fn idle_timer_finished(
        &mut self,
        generation: Generation,
        timer: IdleTimerId,
        expired: bool,
    ) -> Result<(), SupervisorError> {
        let current = self.idle_timer.as_ref().map(|owner| owner.id);
        if !expired
            || current != Some(timer)
            || self.state != SupervisorState::IdleGrace
            || generation != self.metrics.generation.value()
        {
            return Ok(());
        }
        self.idle_timer = None;
        self.emit(TraceDetails {
            kind: TraceKind::IdleTimerExpired,
            retry: None,
            timer: Some(timer),
            delay_millis: Some(IDLE_GRACE),
        });
        self.transition(SupervisorState::Stopping)?;
        if let Some(upstream) = self.upstream.take() {
            upstream
                .stop()
                .await
                .map_err(|_error| SupervisorError::TaskJoin)?;
        }
        self.transition(SupervisorState::Idle)?;
        self.emit(TraceDetails::simple(TraceKind::CleanupComplete));
        Ok(())
    }
}

const fn retry_delay(retry: RetryCount) -> Option<DurationMillis> {
    let [first, second, third] = RETRY_DELAYS;
    match retry.get() {
        1 => Some(first),
        2 => Some(second),
        3 => Some(third),
        _ => None,
    }
}
