use std::sync::Arc;

use crate::limits::{NegotiationCount, ViewerCount};
use crate::metrics::{GatewayState, Metrics};

#[derive(Debug)]
pub(super) struct ViewerReservation {
    metrics: Arc<Metrics>,
}

impl ViewerReservation {
    pub(super) fn acquire(metrics: Arc<Metrics>) -> Result<Self, ()> {
        metrics
            .active_viewers
            .try_increment(ViewerCount::new(1))
            .map_err(|_error| ())?;
        metrics.set_state(GatewayState::ReservingConsumer);
        Ok(Self { metrics })
    }
}

impl Drop for ViewerReservation {
    fn drop(&mut self) {
        let _result = self
            .metrics
            .active_viewers
            .try_decrement(ViewerCount::new(1));
        self.metrics.set_state(GatewayState::Idle);
    }
}

#[derive(Debug)]
pub(super) struct NegotiationReservation {
    metrics: Arc<Metrics>,
}

impl NegotiationReservation {
    pub(super) fn acquire(metrics: Arc<Metrics>) -> Result<Self, ()> {
        metrics
            .negotiations
            .try_increment(NegotiationCount::new(1))
            .map_err(|_error| ())?;
        Ok(Self { metrics })
    }
}

impl Drop for NegotiationReservation {
    fn drop(&mut self) {
        let _result = self
            .metrics
            .negotiations
            .try_decrement(NegotiationCount::new(1));
    }
}
