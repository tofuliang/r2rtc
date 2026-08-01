use std::sync::Arc;

use crate::limits::{MessageCount, SocketCount, TaskCount, ViewerCount};
use crate::metrics::{GaugeError, Metrics};

#[derive(Debug)]
pub(super) struct ViewerLease {
    metrics: Arc<Metrics>,
}

impl ViewerLease {
    pub(crate) fn acquire(metrics: Arc<Metrics>) -> Result<Self, ()> {
        metrics
            .active_viewers
            .try_increment(ViewerCount::new(1))
            .map_err(|_error| ())?;
        Ok(Self { metrics })
    }
}

impl Drop for ViewerLease {
    fn drop(&mut self) {
        let _result = self
            .metrics
            .active_viewers
            .try_decrement(ViewerCount::new(1));
    }
}

#[derive(Debug)]
pub(super) struct TaskLease {
    metrics: Arc<Metrics>,
}

impl TaskLease {
    pub(super) fn acquire(metrics: Arc<Metrics>) -> Result<Self, ()> {
        metrics
            .application_tasks
            .try_increment(TaskCount::new(1))
            .map_err(|_error| ())?;
        Ok(Self { metrics })
    }
}

impl Drop for TaskLease {
    fn drop(&mut self) {
        let _result = self
            .metrics
            .application_tasks
            .try_decrement(TaskCount::new(1));
    }
}

#[derive(Debug)]
pub(super) struct QueueLease {
    metrics: Arc<Metrics>,
}

impl QueueLease {
    pub(crate) fn acquire(metrics: Arc<Metrics>) -> Result<Self, ()> {
        metrics
            .supervisor_queue_messages
            .try_increment(MessageCount::new(1))
            .map_err(|_error| ())?;
        Ok(Self { metrics })
    }
}

impl Drop for QueueLease {
    fn drop(&mut self) {
        let _result = self
            .metrics
            .supervisor_queue_messages
            .try_decrement(MessageCount::new(1));
    }
}

/// RAII socket gauge token owned by a peer handle.
#[derive(Debug)]
pub struct SocketLease {
    metrics: Arc<Metrics>,
}

impl SocketLease {
    /// Records one opened socket until this token is dropped.
    pub fn acquire(metrics: Arc<Metrics>) -> Result<Self, GaugeError<SocketCount>> {
        metrics
            .socket_count
            .try_increment(SocketCount::new(1))
            .map(|_value| ())?;
        Ok(Self { metrics })
    }
}

impl Drop for SocketLease {
    fn drop(&mut self) {
        let _result = self.metrics.socket_count.try_decrement(SocketCount::new(1));
    }
}
