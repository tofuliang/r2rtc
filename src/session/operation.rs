use std::sync::Arc;

use std::time::Duration;

use tokio::sync::watch;

use crate::limits::{DurationMillis, Generation, RetryCount, ViewerId};

use super::backend::{
    NegotiationResult, OperationContext, PeerHandle, SessionBackend, SessionFailure,
};
use super::cancel::Cancellation;
use super::trace::IdleTimerId;

#[derive(Debug)]
pub(super) enum OperationOutcome {
    Ingress {
        generation: Generation,
        retry: RetryCount,
        result: Result<PeerHandle, SessionFailure>,
    },
    Negotiation {
        generation: Generation,
        viewer_id: ViewerId,
        result: Option<NegotiationResult>,
    },
    ViewerGone {
        generation: Generation,
        viewer_id: ViewerId,
    },
    IdleTimer {
        generation: Generation,
        timer: IdleTimerId,
        expired: bool,
    },
}

pub(super) async fn start_ingress(
    backend: Arc<dyn SessionBackend>,
    generation: Generation,
    retry: RetryCount,
    delay: Option<DurationMillis>,
    cancellation: Cancellation,
) -> OperationOutcome {
    if let Some(delay) = delay {
        let completed = tokio::select! {
            biased;
            () = cancellation.clone().cancelled() => false,
            () = tokio::time::sleep(Duration::from_millis(delay.get())) => true,
        };
        if !completed {
            return OperationOutcome::Ingress {
                generation,
                retry,
                result: Err(SessionFailure::Cancelled),
            };
        }
    }
    let context = OperationContext::new(generation, retry, None, cancellation.clone());
    let operation = backend.start_ingress(context);
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(SessionFailure::Cancelled),
        result = operation => result,
    };
    OperationOutcome::Ingress {
        generation,
        retry,
        result,
    }
}

pub(super) async fn negotiate_egress(
    backend: Arc<dyn SessionBackend>,
    generation: Generation,
    viewer_id: ViewerId,
    upstream: PeerHandle,
    cancellation: Cancellation,
) -> OperationOutcome {
    let context = OperationContext::new(
        generation,
        RetryCount::new(0),
        Some(viewer_id),
        cancellation.clone(),
    );
    let operation = backend.negotiate_egress(context, upstream);
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => None,
        result = operation => Some(result),
    };
    OperationOutcome::Negotiation {
        generation,
        viewer_id,
        result,
    }
}

pub(super) async fn idle_timer(
    generation: Generation,
    timer: IdleTimerId,
    mut cancel: watch::Receiver<bool>,
    mut shutdown: watch::Receiver<bool>,
    delay: DurationMillis,
) -> OperationOutcome {
    let expired = tokio::select! {
        biased;
        _ = shutdown.wait_for(|cancelled| *cancelled) => false,
        _ = cancel.wait_for(|cancelled| *cancelled) => false,
        () = tokio::time::sleep(Duration::from_millis(delay.get())) => true,
    };
    OperationOutcome::IdleTimer {
        generation,
        timer,
        expired,
    }
}
