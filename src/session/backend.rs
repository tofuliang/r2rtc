use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use thiserror::Error;

use crate::limits::{Generation, RetryCount, ViewerId};

use super::cancel::Cancellation;

/// Owned future returned by a session backend operation.
pub type BackendFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Cancellation-aware context for one backend operation.
#[derive(Clone, Debug)]
pub struct OperationContext {
    generation: Generation,
    retry: RetryCount,
    viewer_id: Option<ViewerId>,
    cancellation: Cancellation,
}

impl OperationContext {
    pub(super) const fn new(
        generation: Generation,
        retry: RetryCount,
        viewer_id: Option<ViewerId>,
        cancellation: Cancellation,
    ) -> Self {
        Self {
            generation,
            retry,
            viewer_id,
            cancellation,
        }
    }

    /// Returns the upstream generation owned by this operation.
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Returns the zero-based retry number.
    pub const fn retry(&self) -> RetryCount {
        self.retry
    }

    /// Returns the viewer associated with an egress operation.
    pub const fn viewer_id(&self) -> Option<ViewerId> {
        self.viewer_id
    }

    /// Completes when the viewer, phase, or supervisor is cancelled.
    pub async fn cancelled(self) {
        self.cancellation.cancelled().await;
    }
}

/// One owned ingress or egress peer resource.
pub trait SessionPeer: std::fmt::Debug + Send + Sync {
    /// Reports whether an idle upstream can be reused safely.
    fn is_healthy(&self) -> bool;

    /// Stops and joins peer-owned background work before releasing resources.
    fn stop(&self) -> BackendFuture<Result<(), PeerStopError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Type-erased peer handle retained by the supervisor.
#[derive(Clone, Debug)]
pub struct PeerHandle(Arc<dyn SessionPeer>);

impl PeerHandle {
    /// Wraps an owned peer resource.
    pub fn new(peer: impl SessionPeer + 'static) -> Self {
        Self(Arc::new(peer))
    }

    pub(crate) fn is_healthy(&self) -> bool {
        self.0.is_healthy()
    }

    pub(crate) async fn stop(&self) -> Result<(), PeerStopError> {
        self.0.stop().await
    }
}

/// Failure while stopping peer-owned background work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum PeerStopError {
    /// A peer-owned task did not join successfully.
    #[error("peer-owned task join failed")]
    TaskJoin,
}

/// Typed lifecycle failures returned to a viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SessionFailure {
    /// The upstream could not be started after the bounded retry sequence.
    #[error("ingress startup failed")]
    IngressUnavailable,
    /// The upstream produced no media within its deadline.
    #[error("ingress produced no media")]
    NoMedia,
    /// The downstream peer negotiation failed.
    #[error("egress negotiation failed")]
    NegotiationFailed,
    /// The viewer cancelled the lifecycle before activation.
    #[error("viewer cancelled")]
    Cancelled,
    /// A plan-fixed resource limit rejected the operation.
    #[error("session resource limit reached")]
    ResourceLimit,
}

/// Result of negotiating an egress while preserving upstream ownership.
#[derive(Debug)]
pub struct NegotiationResult {
    upstream: PeerHandle,
    egress: Result<PeerHandle, SessionFailure>,
}

impl NegotiationResult {
    /// Creates a successful negotiation result.
    pub const fn success(upstream: PeerHandle, egress: PeerHandle) -> Self {
        Self {
            upstream,
            egress: Ok(egress),
        }
    }

    /// Creates a failed negotiation result that returns the upstream handle.
    pub const fn failure(upstream: PeerHandle, error: SessionFailure) -> Self {
        Self {
            upstream,
            egress: Err(error),
        }
    }

    pub(crate) fn into_parts(self) -> (PeerHandle, Result<PeerHandle, SessionFailure>) {
        (self.upstream, self.egress)
    }
}

/// Adapter boundary implemented by the ingress and egress assemblies.
pub trait SessionBackend: std::fmt::Debug + Send + Sync + 'static {
    /// Starts one upstream generation.
    fn start_ingress(
        &self,
        context: OperationContext,
    ) -> BackendFuture<Result<PeerHandle, SessionFailure>>;

    /// Negotiates one downstream peer while retaining the supplied upstream.
    fn negotiate_egress(
        &self,
        context: OperationContext,
        upstream: PeerHandle,
    ) -> BackendFuture<NegotiationResult>;
}
