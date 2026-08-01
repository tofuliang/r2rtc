use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use tokio::sync::Mutex;

use crate::limits::{Generation, ReconnectCount, ViewerId};
use crate::metrics::Metrics;
use crate::session::{
    BackendFuture, NegotiationResult, OperationContext, PeerHandle, PeerStopError, SessionBackend,
    SessionFailure, SessionPeer, acquire_task_lease,
};
use crate::webrtc::{CamAppIngress, CamAppIngressConfig, CamAppIngressError};

use super::ingress_hub::{IngressHub, SharedIngress};

#[derive(Debug)]
pub(super) struct SourceRegistry {
    current: Mutex<Option<PublishedSource>>,
    started: AtomicBool,
}

impl SourceRegistry {
    pub(super) const fn new() -> Self {
        Self {
            current: Mutex::const_new(None),
            started: AtomicBool::new(false),
        }
    }

    async fn publish(&self, source: &Arc<IngressHub>) {
        *self.current.lock().await = Some(PublishedSource {
            generation: source.generation(),
            source: Arc::downgrade(source),
        });
    }

    pub(super) async fn source(
        &self,
        generation: Generation,
        viewer_id: ViewerId,
    ) -> Option<SharedIngress> {
        let published = self.current.lock().await;
        let source = published
            .as_ref()
            .filter(|current| current.generation == generation)
            .map(|current| Weak::clone(&current.source));
        drop(published);
        source?.upgrade()?.subscribe(viewer_id).ok()
    }

    async fn available(&self, generation: Generation) -> bool {
        let published = self.current.lock().await;
        published
            .as_ref()
            .filter(|current| current.generation == generation)
            .and_then(|current| current.source.upgrade())
            .is_some_and(|source| source.healthy())
    }

    fn record_start(&self, metrics: &Metrics) -> Result<(), SessionFailure> {
        if self.started.swap(true, Ordering::SeqCst) {
            metrics
                .reconnects
                .increment(ReconnectCount::new(1))
                .map_err(|_error| SessionFailure::ResourceLimit)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct PublishedSource {
    generation: Generation,
    source: Weak<IngressHub>,
}

#[derive(Debug)]
pub(super) struct GatewayBackend {
    config: CamAppIngressConfig,
    metrics: Arc<Metrics>,
    registry: Arc<SourceRegistry>,
}

impl GatewayBackend {
    pub(super) const fn new(
        config: CamAppIngressConfig,
        metrics: Arc<Metrics>,
        registry: Arc<SourceRegistry>,
    ) -> Self {
        Self {
            config,
            metrics,
            registry,
        }
    }
}

impl SessionBackend for GatewayBackend {
    fn start_ingress(
        &self,
        context: OperationContext,
    ) -> BackendFuture<Result<PeerHandle, SessionFailure>> {
        let config = self.config.clone();
        let metrics = Arc::clone(&self.metrics);
        let registry = Arc::clone(&self.registry);
        Box::pin(async move {
            registry.record_start(&metrics)?;
            let generation = context.generation();
            let retry = context.retry();
            let source = CamAppIngress::connect(config, Arc::clone(&metrics), context)
                .await
                .map_err(|error| {
                    ingress_start_failed(generation, retry, &error);
                    CamAppIngress::session_failure(&error)
                })?;
            let codecs = source.h264_payloads().to_vec();
            let task_lease =
                acquire_task_lease(metrics).map_err(|()| SessionFailure::ResourceLimit)?;
            let hub = Arc::new(IngressHub::new(generation, source, codecs, task_lease));
            registry.publish(&hub).await;
            Ok(PeerHandle::new(GatewayPeer(hub)))
        })
    }

    fn negotiate_egress(
        &self,
        context: OperationContext,
        upstream: PeerHandle,
    ) -> BackendFuture<NegotiationResult> {
        let registry = Arc::clone(&self.registry);
        Box::pin(async move {
            let source_ready =
                context.viewer_id().is_some() && registry.available(context.generation()).await;
            if upstream.is_healthy() && source_ready {
                NegotiationResult::success(upstream, PeerHandle::new(ReadyPeer))
            } else {
                NegotiationResult::failure(upstream, SessionFailure::NegotiationFailed)
            }
        })
    }
}

fn ingress_start_failed(
    generation: Generation,
    retry: crate::limits::RetryCount,
    error: &CamAppIngressError,
) {
    tracing::warn!(
        generation = generation.get(),
        retry = retry.get(),
        error = ?error,
        "cam_app ingress startup failed"
    );
}

#[derive(Debug)]
struct GatewayPeer(Arc<IngressHub>);

impl SessionPeer for GatewayPeer {
    fn is_healthy(&self) -> bool {
        self.0.healthy()
    }

    fn stop(&self) -> BackendFuture<Result<(), PeerStopError>> {
        let hub = Arc::clone(&self.0);
        Box::pin(async move { hub.stop_and_join().await })
    }
}

#[derive(Debug)]
struct ReadyPeer;

impl SessionPeer for ReadyPeer {
    fn is_healthy(&self) -> bool {
        true
    }
}
