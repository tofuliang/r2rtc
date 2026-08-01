#![doc = "Typed resource budget contract tests."]

use std::any::TypeId;

use r2rtc::limits::{
    APPLICATION_TASK_LIMIT, Bytes, CONNECTION_LIMIT, CONTROL_QUEUE_MESSAGE_LIMIT,
    DECODED_SDP_LIMIT, DOWNSTREAM_ANSWER_TIMEOUT, DOWNSTREAM_CONNECT_TIMEOUT, DurationMillis,
    FIRST_COMPLETE_IDR_TIMEOUT, GRACEFUL_SHUTDOWN_TIMEOUT, HTTP_BODY_LIMIT, HTTP_READ_TIMEOUT,
    IDLE_GRACE, MEDIA_QUEUE_BYTE_LIMIT, MEDIA_QUEUE_PACKET_LIMIT, MEDIA_QUEUE_TIMESTAMP_LIMIT,
    MEDIA_QUEUE_TOTAL_BYTE_LIMIT, MEDIA_QUEUE_TOTAL_PACKET_LIMIT,
    MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT, NEGOTIATION_LIMIT, NO_MEDIA_TIMEOUT, PacketCount,
    REORDER_WINDOW_DELAY, REORDER_WINDOW_PACKET_LIMIT, RETRY_DELAYS, RETRY_LIMIT,
    SOCKET_BUFFER_PER_DIRECTION, SUPERVISOR_QUEUE_MESSAGE_LIMIT, UDP_DATAGRAM_LIMIT,
    UPSTREAM_SIGNALING_TIMEOUT, UPSTREAM_TCP_CONNECT_TIMEOUT, VIEWER_LIMIT,
};

#[test]
fn limits_byte_budgets_match_the_approved_scope() {
    // Given: the plan-approved byte budgets.
    // When: their exact byte values are read.
    // Then: every value matches the Scope contract.
    assert_eq!(HTTP_BODY_LIMIT.get(), 131_072);
    assert_eq!(DECODED_SDP_LIMIT.get(), 65_536);
    assert_eq!(UDP_DATAGRAM_LIMIT.get(), 2_048);
    assert_eq!(MEDIA_QUEUE_BYTE_LIMIT.get(), 524_288);
    assert_eq!(SOCKET_BUFFER_PER_DIRECTION.get(), 262_144);
}

#[test]
fn limits_packet_and_timestamp_budgets_match_the_approved_scope() {
    // Given: the plan-approved packet and RTP timestamp budgets.
    // When: their exact counts are read.
    // Then: every value matches the Scope contract.
    assert_eq!(REORDER_WINDOW_PACKET_LIMIT.get(), 64);
    assert_eq!(MEDIA_QUEUE_PACKET_LIMIT.get(), 256);
    assert_eq!(MEDIA_QUEUE_TIMESTAMP_LIMIT.get(), 8);
    assert_eq!(MEDIA_QUEUE_TOTAL_PACKET_LIMIT.get(), 1_024);
    assert_eq!(MEDIA_QUEUE_TOTAL_BYTE_LIMIT.get(), 2_097_152);
    assert_eq!(MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT.get(), 32);
}

#[test]
fn limits_queue_budgets_match_the_approved_scope() {
    // Given: the plan-approved control-plane queue budgets.
    // When: their exact message counts are read.
    // Then: both queues remain bounded to 32 messages.
    assert_eq!(CONTROL_QUEUE_MESSAGE_LIMIT.get(), 32);
    assert_eq!(SUPERVISOR_QUEUE_MESSAGE_LIMIT.get(), 32);
}

#[test]
fn limits_concurrency_budgets_match_the_approved_scope() {
    // Given: the plan-approved connection, negotiation, viewer, and task budgets.
    // When: their exact counts are read.
    // Then: every concurrency limit matches the Scope contract.
    assert_eq!(CONNECTION_LIMIT.get(), 8);
    assert_eq!(NEGOTIATION_LIMIT.get(), 4);
    assert_eq!(VIEWER_LIMIT.get(), 4);
    assert_eq!(APPLICATION_TASK_LIMIT.get(), 23);
}

#[test]
fn limits_timing_budgets_match_the_approved_scope() {
    // Given: the plan-approved timing budgets.
    // When: their millisecond values are read.
    // Then: every deadline matches the Scope contract.
    assert_eq!(HTTP_READ_TIMEOUT.get(), 2_000);
    assert_eq!(UPSTREAM_TCP_CONNECT_TIMEOUT.get(), 1_000);
    assert_eq!(UPSTREAM_SIGNALING_TIMEOUT.get(), 2_000);
    assert_eq!(DOWNSTREAM_ANSWER_TIMEOUT.get(), 2_500);
    assert_eq!(DOWNSTREAM_CONNECT_TIMEOUT.get(), 10_000);
    assert_eq!(FIRST_COMPLETE_IDR_TIMEOUT.get(), 3_000);
    assert_eq!(NO_MEDIA_TIMEOUT.get(), 5_000);
    assert_eq!(IDLE_GRACE.get(), 10_000);
    assert_eq!(GRACEFUL_SHUTDOWN_TIMEOUT.get(), 3_000);
    assert_eq!(REORDER_WINDOW_DELAY.get(), 50);
}

#[test]
fn limits_retry_budget_matches_the_approved_scope() {
    // Given: the plan-approved retry budget.
    // When: the retry count and delay schedule are read.
    // Then: exactly three retries use 250, 500, and 1000 milliseconds.
    assert_eq!(RETRY_LIMIT.get(), 3);
    assert_eq!(RETRY_DELAYS.map(DurationMillis::get), [250, 500, 1_000]);
}

#[test]
fn limits_protocol_quantities_are_distinct_types() {
    // Given: bytes, packets, and durations share an integer representation.
    // When: their Rust type identities are compared.
    // Then: the compiler-facing types remain distinct.
    assert_ne!(TypeId::of::<Bytes>(), TypeId::of::<PacketCount>());
    assert_ne!(TypeId::of::<Bytes>(), TypeId::of::<DurationMillis>());
    assert_ne!(TypeId::of::<PacketCount>(), TypeId::of::<DurationMillis>());
}
