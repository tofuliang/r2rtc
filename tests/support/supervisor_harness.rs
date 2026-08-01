use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use r2rtc::metrics::Metrics;
use r2rtc::session::{
    BackendFuture, NegotiationResult, OperationContext, PeerHandle, SessionBackend, SessionFailure,
    SessionPeer, SocketLease,
};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackendEvent {
    Start { retry: u64 },
    Negotiate,
    Panic { phase: PanicPhase },
    PanicArmed { phase: PanicPhase },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanicPhase {
    Ingress,
    Egress,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum IngressAction {
    Success { healthy: bool },
    Failure(SessionFailure),
    Pending,
    Panic,
    PanicOnCancel,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum EgressAction {
    Success,
    Failure(SessionFailure),
    Pending,
    Panic,
    PanicOnCancel,
}

#[derive(Debug)]
pub(crate) struct ScriptedBackend {
    metrics: Arc<Metrics>,
    ingress: Mutex<VecDeque<IngressAction>>,
    egress: Mutex<VecDeque<EgressAction>>,
    start_calls: AtomicUsize,
    negotiate_calls: AtomicUsize,
    dropped_peers: Arc<AtomicUsize>,
    events: broadcast::Sender<BackendEvent>,
}

impl ScriptedBackend {
    pub(crate) fn new(
        metrics: Arc<Metrics>,
        ingress: impl IntoIterator<Item = IngressAction>,
        egress: impl IntoIterator<Item = EgressAction>,
    ) -> Self {
        let (events, _receiver) = broadcast::channel(64);
        Self {
            metrics,
            ingress: Mutex::new(ingress.into_iter().collect()),
            egress: Mutex::new(egress.into_iter().collect()),
            start_calls: AtomicUsize::new(0),
            negotiate_calls: AtomicUsize::new(0),
            dropped_peers: Arc::new(AtomicUsize::new(0)),
            events,
        }
    }

    pub(crate) fn immediate(metrics: Arc<Metrics>) -> Self {
        Self::new(metrics, [], [])
    }

    pub(crate) fn start_calls(&self) -> usize {
        self.start_calls.load(Ordering::SeqCst)
    }

    pub(crate) fn negotiate_calls(&self) -> usize {
        self.negotiate_calls.load(Ordering::SeqCst)
    }

    pub(crate) fn dropped_peers(&self) -> usize {
        self.dropped_peers.load(Ordering::SeqCst)
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<BackendEvent> {
        self.events.subscribe()
    }

    fn next_ingress(&self) -> Result<IngressAction, SessionFailure> {
        self.ingress
            .lock()
            .map_err(|_error| SessionFailure::ResourceLimit)
            .map(|mut actions| {
                actions
                    .pop_front()
                    .unwrap_or(IngressAction::Success { healthy: true })
            })
    }

    fn next_egress(&self) -> Result<EgressAction, SessionFailure> {
        self.egress
            .lock()
            .map_err(|_error| SessionFailure::ResourceLimit)
            .map(|mut actions| actions.pop_front().unwrap_or(EgressAction::Success))
    }

    fn peer(&self, healthy: bool) -> Result<PeerHandle, SessionFailure> {
        let socket = SocketLease::acquire(Arc::clone(&self.metrics))
            .map_err(|_error| SessionFailure::ResourceLimit)?;
        Ok(PeerHandle::new(TrackedPeer {
            healthy,
            _socket: socket,
            dropped: Arc::clone(&self.dropped_peers),
        }))
    }
}

impl SessionBackend for ScriptedBackend {
    fn start_ingress(
        &self,
        context: OperationContext,
    ) -> BackendFuture<Result<PeerHandle, SessionFailure>> {
        self.start_calls.fetch_add(1, Ordering::SeqCst);
        let _event = self.events.send(BackendEvent::Start {
            retry: context.retry().get(),
        });
        match self.next_ingress() {
            Ok(IngressAction::Success { healthy }) => {
                let result = self.peer(healthy);
                Box::pin(async move { result })
            }
            Ok(IngressAction::Failure(error)) | Err(error) => Box::pin(async move { Err(error) }),
            Ok(IngressAction::Pending) => Box::pin(async move {
                context.cancelled().await;
                Err(SessionFailure::Cancelled)
            }),
            Ok(IngressAction::Panic) => {
                let events = self.events.clone();
                Box::pin(async move {
                    let _event = events.send(BackendEvent::Panic {
                        phase: PanicPhase::Ingress,
                    });
                    panic_owned_task(PanicPhase::Ingress)
                })
            }
            Ok(IngressAction::PanicOnCancel) => {
                let events = self.events.clone();
                Box::pin(async move {
                    let _panic = PanicOnDrop(PanicPhase::Ingress);
                    let _event = events.send(BackendEvent::PanicArmed {
                        phase: PanicPhase::Ingress,
                    });
                    context.cancelled().await;
                    Err(SessionFailure::Cancelled)
                })
            }
        }
    }

    fn negotiate_egress(
        &self,
        context: OperationContext,
        upstream: PeerHandle,
    ) -> BackendFuture<NegotiationResult> {
        self.negotiate_calls.fetch_add(1, Ordering::SeqCst);
        let _event = self.events.send(BackendEvent::Negotiate);
        match self.next_egress() {
            Ok(EgressAction::Success) => {
                let egress = self.peer(true);
                Box::pin(async move {
                    match egress {
                        Ok(egress) => NegotiationResult::success(upstream, egress),
                        Err(error) => NegotiationResult::failure(upstream, error),
                    }
                })
            }
            Ok(EgressAction::Failure(error)) | Err(error) => {
                Box::pin(async move { NegotiationResult::failure(upstream, error) })
            }
            Ok(EgressAction::Pending) => Box::pin(async move {
                context.cancelled().await;
                NegotiationResult::failure(upstream, SessionFailure::Cancelled)
            }),
            Ok(EgressAction::Panic) => {
                let events = self.events.clone();
                Box::pin(async move {
                    let _upstream = upstream;
                    let _event = events.send(BackendEvent::Panic {
                        phase: PanicPhase::Egress,
                    });
                    panic_owned_task(PanicPhase::Egress)
                })
            }
            Ok(EgressAction::PanicOnCancel) => {
                let events = self.events.clone();
                Box::pin(async move {
                    let held_upstream = upstream;
                    let _panic = PanicOnDrop(PanicPhase::Egress);
                    let _event = events.send(BackendEvent::PanicArmed {
                        phase: PanicPhase::Egress,
                    });
                    context.cancelled().await;
                    NegotiationResult::failure(held_upstream, SessionFailure::Cancelled)
                })
            }
        }
    }
}

#[derive(Debug)]
struct TrackedPeer {
    healthy: bool,
    _socket: SocketLease,
    dropped: Arc<AtomicUsize>,
}

impl SessionPeer for TrackedPeer {
    fn is_healthy(&self) -> bool {
        self.healthy
    }
}

impl Drop for TrackedPeer {
    fn drop(&mut self) {
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Debug)]
struct PanicOnDrop(PanicPhase);

impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        panic_owned_task(self.0);
    }
}

fn panic_owned_task(phase: PanicPhase) -> ! {
    let message = match phase {
        PanicPhase::Ingress => "scripted ingress task panic",
        PanicPhase::Egress => "scripted egress task panic",
    };
    std::panic::resume_unwind(Box::new(message))
}
