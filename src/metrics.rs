//! Atomic health registry and immutable snapshots.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::limits::{
    APPLICATION_TASK_LIMIT, Bytes, CONNECTION_LIMIT, CONTROL_QUEUE_MESSAGE_LIMIT, ConnectionCount,
    DropCount, Generation, KeyframeRequestCount, MEDIA_QUEUE_TOTAL_BYTE_LIMIT,
    MEDIA_QUEUE_TOTAL_PACKET_LIMIT, MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT, MessageCount,
    NEGOTIATION_LIMIT, NegotiationCount, PacketCount, ReconnectCount,
    SUPERVISOR_QUEUE_MESSAGE_LIMIT, SocketCount, TaskCount, TimestampCount, VIEWER_LIMIT,
    ViewerCount,
};
pub use crate::metric_atomic::{Counter, CounterError, Gauge, GaugeError};

/// Supervisor lifecycle state exposed by the health snapshot.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum GatewayState {
    /// No viewer or upstream session exists.
    #[default]
    Idle,
    /// The single viewer slot is being reserved.
    ReservingConsumer,
    /// The upstream peer is starting.
    StartingIngress,
    /// The downstream peer is negotiating.
    NegotiatingEgress,
    /// Media is actively bridged.
    Active,
    /// The upstream peer is retained for the idle grace period.
    IdleGrace,
    /// Owned resources are stopping and joining.
    Stopping,
}

impl GatewayState {
    const fn code(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::ReservingConsumer => 1,
            Self::StartingIngress => 2,
            Self::NegotiatingEgress => 3,
            Self::Active => 4,
            Self::IdleGrace => 5,
            Self::Stopping => 6,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Idle),
            1 => Some(Self::ReservingConsumer),
            2 => Some(Self::StartingIngress),
            3 => Some(Self::NegotiatingEgress),
            4 => Some(Self::Active),
            5 => Some(Self::IdleGrace),
            6 => Some(Self::Stopping),
            _ => None,
        }
    }
}

/// Atomic metrics registry with plan-fixed gauge capacities.
#[derive(Debug)]
#[non_exhaustive]
pub struct Metrics {
    state: AtomicU8,
    /// Session generation counter.
    pub generation: Counter<Generation>,
    /// Active viewer gauge.
    pub active_viewers: Gauge<ViewerCount>,
    /// Upstream reconnect counter.
    pub reconnects: Counter<ReconnectCount>,
    /// Inbound RTP packet counter.
    pub inbound_packets: Counter<PacketCount>,
    /// Inbound RTP byte counter.
    pub inbound_bytes: Counter<Bytes>,
    /// Outbound RTP packet counter.
    pub outbound_packets: Counter<PacketCount>,
    /// Outbound RTP byte counter.
    pub outbound_bytes: Counter<Bytes>,
    /// Reorder drop counter.
    pub reorder_drops: Counter<DropCount>,
    /// Media queue drop counter.
    pub queue_drops: Counter<DropCount>,
    /// PLI request counter.
    pub pli_count: Counter<KeyframeRequestCount>,
    /// Active application task gauge.
    pub application_tasks: Gauge<TaskCount>,
    /// Open socket gauge.
    pub socket_count: Gauge<SocketCount>,
    /// Active HTTP connection gauge.
    pub http_connections: Gauge<ConnectionCount>,
    /// Active negotiation gauge.
    pub negotiations: Gauge<NegotiationCount>,
    /// Media queue packet gauge.
    pub media_queue_packets: Gauge<PacketCount>,
    /// Media queue byte gauge.
    pub media_queue_bytes: Gauge<Bytes>,
    /// Media queue distinct RTP timestamp gauge.
    pub media_queue_timestamps: Gauge<TimestampCount>,
    /// Control queue message gauge.
    pub control_queue_messages: Gauge<MessageCount>,
    /// Supervisor queue message gauge.
    pub supervisor_queue_messages: Gauge<MessageCount>,
}

impl Metrics {
    /// Creates an empty registry with only plan-approved capacities.
    pub fn new() -> Self {
        Self {
            state: AtomicU8::new(GatewayState::Idle.code()),
            generation: Counter::new(),
            active_viewers: Gauge::bounded(VIEWER_LIMIT),
            reconnects: Counter::new(),
            inbound_packets: Counter::new(),
            inbound_bytes: Counter::new(),
            outbound_packets: Counter::new(),
            outbound_bytes: Counter::new(),
            reorder_drops: Counter::new(),
            queue_drops: Counter::new(),
            pli_count: Counter::new(),
            application_tasks: Gauge::bounded(APPLICATION_TASK_LIMIT),
            socket_count: Gauge::observed(),
            http_connections: Gauge::bounded(CONNECTION_LIMIT),
            negotiations: Gauge::bounded(NEGOTIATION_LIMIT),
            media_queue_packets: Gauge::bounded(MEDIA_QUEUE_TOTAL_PACKET_LIMIT),
            media_queue_bytes: Gauge::bounded(MEDIA_QUEUE_TOTAL_BYTE_LIMIT),
            media_queue_timestamps: Gauge::bounded(MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT),
            control_queue_messages: Gauge::bounded(CONTROL_QUEUE_MESSAGE_LIMIT),
            supervisor_queue_messages: Gauge::bounded(SUPERVISOR_QUEUE_MESSAGE_LIMIT),
        }
    }

    /// Atomically changes the supervisor state.
    pub fn set_state(&self, state: GatewayState) {
        self.state.store(state.code(), Ordering::SeqCst);
    }

    /// Captures an immutable copy of the current health values.
    ///
    /// Each field is loaded atomically, but the fields are loaded independently.
    /// Concurrent updates may therefore appear in different fields from different
    /// instants; this method does not provide one globally linearizable multi-field
    /// snapshot.
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            state: GatewayState::from_code(self.state.load(Ordering::SeqCst))
                .unwrap_or(GatewayState::Idle),
            generation: self.generation.value(),
            active_viewers: self.active_viewers.value(),
            reconnects: self.reconnects.value(),
            inbound_packets: self.inbound_packets.value(),
            inbound_bytes: self.inbound_bytes.value(),
            outbound_packets: self.outbound_packets.value(),
            outbound_bytes: self.outbound_bytes.value(),
            reorder_drops: self.reorder_drops.value(),
            queue_drops: self.queue_drops.value(),
            pli_count: self.pli_count.value(),
            application_tasks: self.application_tasks.value(),
            socket_count: self.socket_count.value(),
            http_connections: self.http_connections.value(),
            negotiations: self.negotiations.value(),
            media_queue_packets: self.media_queue_packets.value(),
            media_queue_bytes: self.media_queue_bytes.value(),
            media_queue_timestamps: self.media_queue_timestamps.value(),
            control_queue_messages: self.control_queue_messages.value(),
            supervisor_queue_messages: self.supervisor_queue_messages.value(),
        }
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Consistency provided when a metrics snapshot is captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SnapshotConsistency {
    /// Every field is read atomically without a shared multi-field instant.
    PerFieldAtomic,
}

/// Immutable machine-readable health snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct MetricsSnapshot {
    /// Supervisor state.
    pub state: GatewayState,
    /// Session generation.
    pub generation: Generation,
    /// Active viewers.
    pub active_viewers: ViewerCount,
    /// Upstream reconnects.
    pub reconnects: ReconnectCount,
    /// Inbound RTP packets.
    pub inbound_packets: PacketCount,
    /// Inbound RTP bytes.
    pub inbound_bytes: Bytes,
    /// Outbound RTP packets.
    pub outbound_packets: PacketCount,
    /// Outbound RTP bytes.
    pub outbound_bytes: Bytes,
    /// Reorder drops.
    pub reorder_drops: DropCount,
    /// Queue drops.
    pub queue_drops: DropCount,
    /// PLI requests.
    pub pli_count: KeyframeRequestCount,
    /// Active application tasks.
    pub application_tasks: TaskCount,
    /// Open sockets.
    pub socket_count: SocketCount,
    /// Active HTTP connections.
    pub http_connections: ConnectionCount,
    /// Active negotiations.
    pub negotiations: NegotiationCount,
    /// Media queue packets.
    pub media_queue_packets: PacketCount,
    /// Media queue bytes.
    pub media_queue_bytes: Bytes,
    /// Media queue distinct RTP timestamps.
    pub media_queue_timestamps: TimestampCount,
    /// Control queue messages.
    pub control_queue_messages: MessageCount,
    /// Supervisor queue messages.
    pub supervisor_queue_messages: MessageCount,
}

impl MetricsSnapshot {
    /// Consistency guaranteed by [`Metrics::snapshot`].
    pub const CONSISTENCY: SnapshotConsistency = SnapshotConsistency::PerFieldAtomic;
}
