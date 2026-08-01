use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::broadcast;
use tokio::time::Instant;

use crate::limits::{DurationMillis, Generation, RetryCount};
use crate::metrics::{GatewayState, Metrics, MetricsSnapshot};

const TRACE_CAPACITY: usize = 256;

/// Identity of the sole idle timer for an upstream generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(transparent)]
pub struct IdleTimerId(u64);

impl IdleTimerId {
    pub(crate) const fn new(value: u64) -> Self {
        Self(value)
    }
}

/// Machine-readable supervisor lifecycle event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TraceKind {
    /// The exhaustive supervisor state changed.
    Transition,
    /// A bounded retry timer was scheduled.
    RetryScheduled,
    /// The sole idle timer was installed.
    IdleTimerStarted,
    /// The sole idle timer was cancelled for reuse.
    IdleTimerCancelled,
    /// The sole idle timer reached exactly ten seconds.
    IdleTimerExpired,
    /// Owned resources returned to the current baseline.
    CleanupComplete,
    /// An owned lifecycle task panicked or otherwise failed to join.
    OwnedTaskFailed,
    /// Graceful joined shutdown began.
    ShutdownStarted,
    /// Graceful joined shutdown completed.
    ShutdownComplete,
}

/// Bounded trace record containing timing, policy, and gauge evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct TraceEvent {
    /// Monotonic event sequence.
    pub sequence: u64,
    /// Tokio-time offset from supervisor startup.
    pub elapsed_millis: u64,
    /// Upstream generation associated with the event.
    pub generation: Generation,
    /// Event classification.
    pub kind: TraceKind,
    /// State visible through health metrics.
    pub state: GatewayState,
    /// Retry number when this event concerns a retry.
    pub retry: Option<RetryCount>,
    /// Idle timer identity when this event concerns idle grace.
    pub timer: Option<IdleTimerId>,
    /// Timer delay associated with the event.
    pub delay_millis: Option<DurationMillis>,
    /// Per-field atomic resource snapshot after the event.
    pub gauges: MetricsSnapshot,
}

#[derive(Clone, Debug)]
pub(super) struct TraceEmitter {
    inner: Arc<TraceInner>,
}

#[derive(Debug)]
struct TraceInner {
    started: Instant,
    sequence: AtomicU64,
    sender: broadcast::Sender<TraceEvent>,
}

impl TraceEmitter {
    pub(crate) fn channel() -> Self {
        let (sender, _receiver) = broadcast::channel(TRACE_CAPACITY);
        Self {
            inner: Arc::new(TraceInner {
                started: Instant::now(),
                sequence: AtomicU64::new(0),
                sender,
            }),
        }
    }

    pub(crate) fn emit(&self, metrics: &Metrics, generation: Generation, event: TraceDetails) {
        let sequence = self
            .inner
            .sequence
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
                value.checked_add(1)
            })
            .map_or(u64::MAX, |previous| previous.saturating_add(1));
        let elapsed_millis =
            u64::try_from(self.inner.started.elapsed().as_millis()).map_or(u64::MAX, |value| value);
        let gauges = metrics.snapshot();
        let trace = TraceEvent {
            sequence,
            elapsed_millis,
            generation,
            kind: event.kind,
            state: gauges.state,
            retry: event.retry,
            timer: event.timer,
            delay_millis: event.delay_millis,
            gauges,
        };
        tracing::info!(
            sequence = trace.sequence,
            elapsed_millis = trace.elapsed_millis,
            generation = trace.generation.get(),
            kind = trace_kind_name(trace.kind),
            state = gateway_state_name(trace.state),
            retry = trace.retry.map_or(0, RetryCount::get),
            timer = trace.timer.map_or(0, |timer| timer.0),
            delay_millis = trace.delay_millis.map_or(0, DurationMillis::get),
            active_viewers = trace.gauges.active_viewers.get(),
            application_tasks = trace.gauges.application_tasks.get(),
            socket_count = trace.gauges.socket_count.get(),
            "supervisor decision"
        );
        let _result = self.inner.sender.send(trace);
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<TraceEvent> {
        self.inner.sender.subscribe()
    }
}

const fn trace_kind_name(kind: TraceKind) -> &'static str {
    match kind {
        TraceKind::Transition => "transition",
        TraceKind::RetryScheduled => "retry_scheduled",
        TraceKind::IdleTimerStarted => "idle_timer_started",
        TraceKind::IdleTimerCancelled => "idle_timer_cancelled",
        TraceKind::IdleTimerExpired => "idle_timer_expired",
        TraceKind::CleanupComplete => "cleanup_complete",
        TraceKind::OwnedTaskFailed => "owned_task_failed",
        TraceKind::ShutdownStarted => "shutdown_started",
        TraceKind::ShutdownComplete => "shutdown_complete",
    }
}

const fn gateway_state_name(state: GatewayState) -> &'static str {
    match state {
        GatewayState::Idle => "idle",
        GatewayState::ReservingConsumer => "reserving_consumer",
        GatewayState::StartingIngress => "starting_ingress",
        GatewayState::NegotiatingEgress => "negotiating_egress",
        GatewayState::Active => "active",
        GatewayState::IdleGrace => "idle_grace",
        GatewayState::Stopping => "stopping",
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TraceDetails {
    pub(crate) kind: TraceKind,
    pub(crate) retry: Option<RetryCount>,
    pub(crate) timer: Option<IdleTimerId>,
    pub(crate) delay_millis: Option<DurationMillis>,
}

impl TraceDetails {
    pub(crate) const fn transition() -> Self {
        Self {
            kind: TraceKind::Transition,
            retry: None,
            timer: None,
            delay_millis: None,
        }
    }

    pub(crate) const fn simple(kind: TraceKind) -> Self {
        Self {
            kind,
            retry: None,
            timer: None,
            delay_millis: None,
        }
    }
}
