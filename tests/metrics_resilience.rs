#![doc = "Atomic metrics resilience tests."]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use r2rtc::limits::{PacketCount, SocketCount, TaskCount};
use r2rtc::metrics::{
    CounterError, GatewayState, GaugeError, Metrics, MetricsSnapshot, SnapshotConsistency,
};

#[test]
fn metrics_counter_rejects_overflow_without_wrapping() {
    // Given: a packet counter at its numeric maximum.
    let metrics = Metrics::new();
    assert!(
        metrics
            .inbound_packets
            .increment(PacketCount::new(u64::MAX))
            .is_ok()
    );

    // When: one more packet is recorded.
    let rejection = metrics.inbound_packets.increment(PacketCount::new(1));

    // Then: a typed overflow error is returned and the counter does not wrap.
    assert!(
        matches!(rejection, Err(CounterError::Overflow { current, requested })
        if current.get() == u64::MAX && requested.get() == 1)
    );
    assert_eq!(metrics.inbound_packets.value().get(), u64::MAX);
}

#[test]
fn metrics_observational_gauge_rejects_overflow_without_wrapping() {
    // Given: the socket gauge is at its numeric maximum.
    let metrics = Metrics::new();
    let maximum = SocketCount::new(u64::MAX);
    assert!(metrics.socket_count.try_increment(maximum).is_ok());

    // When: one more socket is recorded.
    let rejection = metrics.socket_count.try_increment(SocketCount::new(1));

    // Then: a typed overflow error is returned and the gauge does not wrap.
    assert!(
        matches!(rejection, Err(GaugeError::Overflow { current, requested })
        if current == maximum && requested.get() == 1)
    );
    assert_eq!(metrics.socket_count.value(), maximum);
}

#[test]
fn metrics_gauge_decrement_updates_the_snapshot() {
    // Given: one active application task.
    let metrics = Metrics::new();
    assert!(
        metrics
            .application_tasks
            .try_increment(TaskCount::new(1))
            .is_ok()
    );

    // When: the task completes.
    assert!(
        metrics
            .application_tasks
            .try_decrement(TaskCount::new(1))
            .is_ok()
    );
    let snapshot = metrics.snapshot();

    // Then: the snapshot reports zero active application tasks.
    assert_eq!(snapshot.application_tasks.get(), 0);
}

#[test]
fn metrics_concurrent_updates_preserve_every_increment() {
    // Given: one packet counter shared by four threads.
    let metrics = Arc::new(Metrics::new());

    // When: every thread records one thousand packets concurrently.
    thread::scope(|scope| {
        for _ in 0..4 {
            let shared = Arc::clone(&metrics);
            scope.spawn(move || {
                for _ in 0..1_000 {
                    assert!(
                        shared
                            .inbound_packets
                            .increment(PacketCount::new(1))
                            .is_ok()
                    );
                }
            });
        }
    });

    // Then: all four thousand atomic updates are visible.
    assert_eq!(metrics.inbound_packets.value().get(), 4_000);
}

#[test]
fn metrics_earlier_snapshot_remains_stale_after_later_updates() {
    // Given: a snapshot captured before traffic arrives.
    let metrics = Metrics::new();
    let earlier = metrics.snapshot();

    // When: one inbound packet is recorded and a later snapshot is captured.
    assert!(
        metrics
            .inbound_packets
            .increment(PacketCount::new(1))
            .is_ok()
    );
    let later = metrics.snapshot();

    // Then: the earlier value remains unchanged while the later value advances.
    assert_eq!(earlier.inbound_packets.get(), 0);
    assert_eq!(later.inbound_packets.get(), 1);
}

#[test]
fn metrics_snapshot_declares_per_field_atomic_consistency() {
    // Given: the public snapshot consistency contract.
    // When: its machine-readable consistency level is inspected.
    // Then: callers can distinguish independent atomic fields from one global instant.
    assert_eq!(
        MetricsSnapshot::CONSISTENCY,
        SnapshotConsistency::PerFieldAtomic
    );
}

#[test]
fn metrics_snapshot_fields_remain_atomic_during_concurrent_updates() {
    // Given: two monotonic counters updated together by another thread.
    let metrics = Arc::new(Metrics::new());
    let finished = Arc::new(AtomicBool::new(false));
    let writer_metrics = Arc::clone(&metrics);
    let writer_finished = Arc::clone(&finished);

    // When: snapshots are captured while both fields advance independently.
    let writer = thread::spawn(move || {
        for _ in 0..10_000 {
            assert!(
                writer_metrics
                    .inbound_packets
                    .increment(PacketCount::new(1))
                    .is_ok()
            );
            assert!(
                writer_metrics
                    .outbound_packets
                    .increment(PacketCount::new(1))
                    .is_ok()
            );
        }
        writer_finished.store(true, Ordering::Release);
    });
    let mut previous = metrics.snapshot();
    while !finished.load(Ordering::Acquire) {
        let current = metrics.snapshot();
        assert!(current.inbound_packets.get() >= previous.inbound_packets.get());
        assert!(current.outbound_packets.get() >= previous.outbound_packets.get());
        previous = current;
    }
    assert!(writer.join().is_ok());
    let final_snapshot = metrics.snapshot();

    // Then: each field is complete and monotonic without requiring cross-field equality.
    assert_eq!(final_snapshot.inbound_packets.get(), 10_000);
    assert_eq!(final_snapshot.outbound_packets.get(), 10_000);
}

#[test]
fn metrics_supervisor_states_round_trip_through_atomic_snapshots() {
    // Given: every approved supervisor state.
    let metrics = Metrics::new();
    let states = [
        GatewayState::Idle,
        GatewayState::ReservingConsumer,
        GatewayState::StartingIngress,
        GatewayState::NegotiatingEgress,
        GatewayState::Active,
        GatewayState::IdleGrace,
        GatewayState::Stopping,
    ];

    // When: each state is stored atomically.
    // Then: the following snapshot returns the same state.
    for state in states {
        metrics.set_state(state);
        assert_eq!(metrics.snapshot().state, state);
    }
}
