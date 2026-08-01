use std::sync::{Arc, Mutex};

use tokio::sync::{broadcast, mpsc, oneshot, watch};

use super::backend::{
    BackendFuture, NegotiationResult, OperationContext, PeerHandle, PeerStopError, SessionBackend,
    SessionFailure, SessionPeer,
};
use super::operation::OperationOutcome;
use super::resources::{SocketLease, TaskLease};
use super::runtime::{IdleTimerOwner, SupervisorRuntime, run_owned};
use super::state::SupervisorState;
use super::trace::{IdleTimerId, TraceEmitter, TraceEvent, TraceKind};
use crate::metrics::{GatewayState, Metrics};

#[derive(Debug)]
struct PendingBackend;

impl SessionBackend for PendingBackend {
    fn start_ingress(
        &self,
        _context: OperationContext,
    ) -> BackendFuture<Result<PeerHandle, SessionFailure>> {
        Box::pin(std::future::pending())
    }

    fn negotiate_egress(
        &self,
        _context: OperationContext,
        _upstream: PeerHandle,
    ) -> BackendFuture<NegotiationResult> {
        Box::pin(std::future::pending())
    }
}

#[derive(Debug)]
struct BlockingStopPeer {
    stop_started: Mutex<Option<oneshot::Sender<()>>>,
    stop_release: Mutex<Option<oneshot::Receiver<()>>>,
    _socket: SocketLease,
}

impl SessionPeer for BlockingStopPeer {
    fn is_healthy(&self) -> bool {
        true
    }

    fn stop(&self) -> BackendFuture<Result<(), PeerStopError>> {
        let stop_started = self
            .stop_started
            .lock()
            .ok()
            .and_then(|mut sender| sender.take());
        let stop_release = self
            .stop_release
            .lock()
            .ok()
            .and_then(|mut receiver| receiver.take());
        Box::pin(async move {
            let stop_started = stop_started.ok_or(PeerStopError::TaskJoin)?;
            let stop_release = stop_release.ok_or(PeerStopError::TaskJoin)?;
            stop_started
                .send(())
                .map_err(|()| PeerStopError::TaskJoin)?;
            stop_release.await.map_err(|_error| PeerStopError::TaskJoin)
        })
    }
}

#[tokio::test]
async fn idle_expiry_waits_for_upstream_stop_before_cleanup_complete()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut runtime, metrics, mut trace) = runtime_at(SupervisorState::IdleGrace);
    let (stop_started, stop_started_rx) = oneshot::channel();
    let (stop_release, stop_release_rx) = oneshot::channel();
    let socket = SocketLease::acquire(Arc::clone(&metrics))?;
    runtime.upstream = Some(PeerHandle::new(BlockingStopPeer {
        stop_started: Mutex::new(Some(stop_started)),
        stop_release: Mutex::new(Some(stop_release_rx)),
        _socket: socket,
    }));
    let timer = IdleTimerId::new(1);
    let (timer_cancel, _timer_cancel_rx) = watch::channel(false);
    runtime.idle_timer = Some(IdleTimerOwner {
        id: timer,
        cancel: timer_cancel,
    });
    let generation = metrics.generation.value();

    let task = tokio::spawn(async move {
        runtime
            .handle_outcome(OperationOutcome::IdleTimer {
                generation,
                timer,
                expired: true,
            })
            .await?;
        Ok::<_, super::supervisor::SupervisorError>(runtime)
    });
    stop_started_rx.await?;

    assert!(!task.is_finished());
    assert_eq!(metrics.snapshot().state, GatewayState::Stopping);
    assert_eq!(metrics.snapshot().socket_count.get(), 1);
    assert!(
        std::iter::from_fn(|| trace.try_recv().ok())
            .all(|event| { event.kind != TraceKind::CleanupComplete })
    );

    stop_release
        .send(())
        .map_err(|()| std::io::Error::other("stop receiver dropped"))?;
    let runtime = task.await??;

    assert_eq!(runtime.state, SupervisorState::Idle);
    assert_eq!(metrics.snapshot().socket_count.get(), 0);
    assert_eq!(
        std::iter::from_fn(|| trace.try_recv().ok())
            .last()
            .map(|event| event.kind),
        Some(TraceKind::CleanupComplete)
    );
    Ok(())
}

#[tokio::test]
async fn idle_expiry_maps_upstream_stop_failure_to_task_join()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut runtime, metrics, mut trace) = runtime_at(SupervisorState::IdleGrace);
    let (stop_started, _stop_started_rx) = oneshot::channel();
    let (stop_release, stop_release_rx) = oneshot::channel();
    drop(stop_release);
    runtime.upstream = Some(PeerHandle::new(BlockingStopPeer {
        stop_started: Mutex::new(Some(stop_started)),
        stop_release: Mutex::new(Some(stop_release_rx)),
        _socket: SocketLease::acquire(Arc::clone(&metrics))?,
    }));
    let timer = IdleTimerId::new(1);
    let (timer_cancel, _timer_cancel_rx) = watch::channel(false);
    runtime.idle_timer = Some(IdleTimerOwner {
        id: timer,
        cancel: timer_cancel,
    });

    let result = runtime
        .handle_outcome(OperationOutcome::IdleTimer {
            generation: metrics.generation.value(),
            timer,
            expired: true,
        })
        .await;

    assert!(matches!(
        result,
        Err(super::supervisor::SupervisorError::TaskJoin)
    ));
    assert_eq!(runtime.state, SupervisorState::Stopping);
    assert_eq!(metrics.snapshot().socket_count.get(), 0);
    assert!(
        std::iter::from_fn(|| trace.try_recv().ok())
            .all(|event| event.kind != TraceKind::CleanupComplete)
    );
    Ok(())
}

#[tokio::test]
async fn panicked_join_exit_cleans_every_owned_lifecycle_state()
-> Result<(), Box<dyn std::error::Error>> {
    let states = [
        SupervisorState::ReservingConsumer,
        SupervisorState::StartingIngress,
        SupervisorState::NegotiatingEgress,
        SupervisorState::Active,
        SupervisorState::IdleGrace,
    ];

    for state in states {
        let (mut runtime, metrics, mut trace) = runtime_at(state);
        let lease = TaskLease::acquire(Arc::clone(&metrics))
            .map_err(|()| std::io::Error::other("task lease unavailable"))?;
        runtime.tasks.spawn(run_owned(
            async { std::panic::resume_unwind(Box::new("owned lifecycle phase panic")) },
            lease,
        ));
        let joined = runtime.tasks.join_next().await;

        runtime.handle_task_exit(joined).await?;

        assert_eq!(runtime.state, SupervisorState::Idle);
        assert_eq!(metrics.snapshot().state, GatewayState::Idle);
        assert_eq!(metrics.snapshot().application_tasks.get(), 0);
        assert_terminal_cleanup(&mut trace);
    }
    Ok(())
}

#[tokio::test]
async fn missing_join_exit_is_typed_and_uses_terminal_cleanup()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut runtime, metrics, mut trace) = runtime_at(SupervisorState::StartingIngress);

    runtime.handle_task_exit(None).await?;

    assert_eq!(runtime.state, SupervisorState::Idle);
    assert_eq!(metrics.snapshot().application_tasks.get(), 0);
    assert_terminal_cleanup(&mut trace);
    Ok(())
}

fn runtime_at(
    state: SupervisorState,
) -> (
    SupervisorRuntime,
    Arc<Metrics>,
    broadcast::Receiver<TraceEvent>,
) {
    let metrics = Arc::new(Metrics::new());
    metrics.set_state(state.gateway());
    let (_commands, receiver) = mpsc::channel(1);
    let (_shutdown, shutdown) = watch::channel(false);
    let emitter = TraceEmitter::channel();
    let trace = emitter.subscribe();
    let mut runtime = SupervisorRuntime::new(
        Arc::clone(&metrics),
        Arc::new(PendingBackend),
        receiver,
        shutdown,
        emitter,
    );
    runtime.state = state;
    (runtime, metrics, trace)
}

fn assert_terminal_cleanup(trace: &mut broadcast::Receiver<TraceEvent>) {
    let events = std::iter::from_fn(|| trace.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(
        events.first().map(|event| event.kind),
        Some(TraceKind::OwnedTaskFailed)
    );
    assert_eq!(
        events.last().map(|event| event.kind),
        Some(TraceKind::CleanupComplete)
    );
    assert_eq!(
        events.last().map(|event| event.state),
        Some(GatewayState::Idle)
    );
}
