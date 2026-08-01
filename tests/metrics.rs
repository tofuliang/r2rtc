#![doc = "Atomic metrics contract tests."]

use r2rtc::limits::{
    APPLICATION_TASK_LIMIT, Bytes, CONNECTION_LIMIT, CONTROL_QUEUE_MESSAGE_LIMIT, DropCount,
    Generation, KeyframeRequestCount, MEDIA_QUEUE_TOTAL_BYTE_LIMIT, MEDIA_QUEUE_TOTAL_PACKET_LIMIT,
    MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT, NEGOTIATION_LIMIT, PacketCount, ReconnectCount,
    SUPERVISOR_QUEUE_MESSAGE_LIMIT, SocketCount, VIEWER_LIMIT,
};
use r2rtc::metrics::{GatewayState, GaugeError, Metrics};

#[test]
fn metrics_snapshot_records_required_state_and_counters() {
    // Given: a new metrics registry.
    let metrics = Metrics::new();

    // When: state and monotonic health counters are recorded.
    metrics.set_state(GatewayState::Active);
    assert!(metrics.generation.increment(Generation::new(2)).is_ok());
    assert!(metrics.reconnects.increment(ReconnectCount::new(3)).is_ok());
    assert!(
        metrics
            .inbound_packets
            .increment(PacketCount::new(4))
            .is_ok()
    );
    assert!(metrics.inbound_bytes.increment(Bytes::new(5)).is_ok());
    assert!(
        metrics
            .outbound_packets
            .increment(PacketCount::new(6))
            .is_ok()
    );
    assert!(metrics.outbound_bytes.increment(Bytes::new(7)).is_ok());
    assert!(metrics.reorder_drops.increment(DropCount::new(8)).is_ok());
    assert!(metrics.queue_drops.increment(DropCount::new(9)).is_ok());
    assert!(
        metrics
            .pli_count
            .increment(KeyframeRequestCount::new(10))
            .is_ok()
    );
    let snapshot = metrics.snapshot();

    // Then: the snapshot exposes every required state and counter field.
    assert_eq!(snapshot.state, GatewayState::Active);
    assert_eq!(snapshot.generation.get(), 2);
    assert_eq!(snapshot.reconnects.get(), 3);
    assert_eq!(snapshot.inbound_packets.get(), 4);
    assert_eq!(snapshot.inbound_bytes.get(), 5);
    assert_eq!(snapshot.outbound_packets.get(), 6);
    assert_eq!(snapshot.outbound_bytes.get(), 7);
    assert_eq!(snapshot.reorder_drops.get(), 8);
    assert_eq!(snapshot.queue_drops.get(), 9);
    assert_eq!(snapshot.pli_count.get(), 10);
}

#[test]
fn metrics_snapshot_records_every_required_gauge() {
    // Given: a new metrics registry.
    let metrics = Metrics::new();

    // When: every required gauge is incremented with a typed quantity.
    assert!(metrics.active_viewers.try_increment(VIEWER_LIMIT).is_ok());
    assert!(
        metrics
            .application_tasks
            .try_increment(APPLICATION_TASK_LIMIT)
            .is_ok()
    );
    assert!(
        metrics
            .socket_count
            .try_increment(SocketCount::new(12))
            .is_ok()
    );
    assert!(
        metrics
            .http_connections
            .try_increment(CONNECTION_LIMIT)
            .is_ok()
    );
    assert!(
        metrics
            .negotiations
            .try_increment(NEGOTIATION_LIMIT)
            .is_ok()
    );
    assert!(
        metrics
            .media_queue_packets
            .try_increment(PacketCount::new(13))
            .is_ok()
    );
    assert!(
        metrics
            .media_queue_bytes
            .try_increment(Bytes::new(14))
            .is_ok()
    );
    assert!(
        metrics
            .media_queue_timestamps
            .try_increment(MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT)
            .is_ok()
    );
    assert!(
        metrics
            .control_queue_messages
            .try_increment(CONTROL_QUEUE_MESSAGE_LIMIT)
            .is_ok()
    );
    assert!(
        metrics
            .supervisor_queue_messages
            .try_increment(SUPERVISOR_QUEUE_MESSAGE_LIMIT)
            .is_ok()
    );
    let snapshot = metrics.snapshot();

    // Then: the snapshot exposes every required gauge field.
    assert_eq!(snapshot.active_viewers, VIEWER_LIMIT);
    assert_eq!(snapshot.application_tasks, APPLICATION_TASK_LIMIT);
    assert_eq!(snapshot.socket_count.get(), 12);
    assert_eq!(snapshot.http_connections, CONNECTION_LIMIT);
    assert_eq!(snapshot.negotiations, NEGOTIATION_LIMIT);
    assert_eq!(snapshot.media_queue_packets.get(), 13);
    assert_eq!(snapshot.media_queue_bytes.get(), 14);
    assert_eq!(
        snapshot.media_queue_timestamps,
        MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT
    );
    assert_eq!(snapshot.control_queue_messages, CONTROL_QUEUE_MESSAGE_LIMIT);
    assert_eq!(
        snapshot.supervisor_queue_messages,
        SUPERVISOR_QUEUE_MESSAGE_LIMIT
    );
}

#[test]
fn metrics_gauges_use_only_approved_capacities() {
    // Given: a metrics registry with no runtime configuration.
    let metrics = Metrics::new();

    // When: gauge capacities are inspected.
    // Then: bounded gauges use exact Scope limits and sockets remain observational.
    assert_eq!(metrics.active_viewers.capacity(), Some(VIEWER_LIMIT));
    assert_eq!(
        metrics.application_tasks.capacity(),
        Some(APPLICATION_TASK_LIMIT)
    );
    assert_eq!(metrics.http_connections.capacity(), Some(CONNECTION_LIMIT));
    assert_eq!(metrics.negotiations.capacity(), Some(NEGOTIATION_LIMIT));
    assert_eq!(
        metrics.media_queue_packets.capacity(),
        Some(MEDIA_QUEUE_TOTAL_PACKET_LIMIT)
    );
    assert_eq!(
        metrics.media_queue_bytes.capacity(),
        Some(MEDIA_QUEUE_TOTAL_BYTE_LIMIT)
    );
    assert_eq!(
        metrics.media_queue_timestamps.capacity(),
        Some(MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT)
    );
    assert_eq!(
        metrics.control_queue_messages.capacity(),
        Some(CONTROL_QUEUE_MESSAGE_LIMIT)
    );
    assert_eq!(
        metrics.supervisor_queue_messages.capacity(),
        Some(SUPERVISOR_QUEUE_MESSAGE_LIMIT)
    );
    assert_eq!(metrics.socket_count.capacity(), None);
}

#[test]
fn metrics_gauge_rejects_capacity_violation_without_changing_value() {
    // Given: the viewer gauge is at its approved capacity.
    let metrics = Metrics::new();
    assert!(metrics.active_viewers.try_increment(VIEWER_LIMIT).is_ok());

    // When: another viewer is reserved.
    let rejection = metrics.active_viewers.try_increment(VIEWER_LIMIT);

    // Then: a typed capacity error is returned and the gauge is unchanged.
    assert!(matches!(rejection, Err(GaugeError::CapacityExceeded {
        current,
        requested,
        capacity,
    }) if current == VIEWER_LIMIT && requested == VIEWER_LIMIT && capacity == VIEWER_LIMIT));
    assert_eq!(metrics.active_viewers.value(), VIEWER_LIMIT);
}

#[test]
fn metrics_gauge_rejects_underflow_without_changing_value() {
    // Given: the viewer gauge is zero.
    let metrics = Metrics::new();

    // When: one viewer is released.
    let rejection = metrics.active_viewers.try_decrement(VIEWER_LIMIT);

    // Then: a typed underflow error is returned and the gauge is unchanged.
    assert!(
        matches!(rejection, Err(GaugeError::Underflow { current, requested })
        if current.get() == 0 && requested == VIEWER_LIMIT)
    );
    assert_eq!(metrics.active_viewers.value().get(), 0);
}
