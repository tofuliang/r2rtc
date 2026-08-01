//! Typed resource and timing budgets.
//!
//! ```compile_fail
//! use r2rtc::limits::{Bytes, PacketCount};
//!
//! let packets = PacketCount::new(1);
//! let _: Bytes = packets;
//! ```
//!
//! ```compile_fail
//! use r2rtc::limits::{Bytes, DurationMillis};
//!
//! let timeout = DurationMillis::new(1);
//! let _: Bytes = timeout;
//! ```

use std::fmt;

mod sealed {
    pub trait Sealed {}
}

/// A quantity that can be stored in an atomic metric.
pub trait AtomicQuantity: sealed::Sealed + Copy {
    /// Reconstructs a typed quantity from its atomic representation.
    #[doc(hidden)]
    fn from_atomic(value: u64) -> Self;

    /// Returns the atomic representation.
    #[doc(hidden)]
    fn into_atomic(self) -> u64;
}

macro_rules! quantity {
    ($name:ident, $documentation:literal) => {
        #[doc = $documentation]
        #[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
        #[serde(transparent)]
        pub struct $name(u64);

        impl $name {
            /// Creates a typed quantity.
            pub const fn new(value: u64) -> Self {
                Self(value)
            }

            /// Returns the underlying scalar in this quantity's declared unit.
            pub const fn get(self) -> u64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(formatter)
            }
        }

        impl sealed::Sealed for $name {}

        impl AtomicQuantity for $name {
            fn from_atomic(value: u64) -> Self {
                Self(value)
            }

            fn into_atomic(self) -> u64 {
                self.0
            }
        }
    };
}

quantity!(Bytes, "A byte count.");
quantity!(PacketCount, "An RTP or UDP packet count.");
quantity!(DurationMillis, "A duration measured in milliseconds.");
quantity!(RetryCount, "A retry attempt count.");
quantity!(ConnectionCount, "An HTTP connection count.");
quantity!(TaskCount, "An application task count.");
quantity!(MessageCount, "A control-plane message count.");
quantity!(TimestampCount, "A distinct RTP timestamp count.");
quantity!(NegotiationCount, "A concurrent negotiation count.");
quantity!(ViewerCount, "An active viewer count.");
quantity!(SocketCount, "An open socket count.");
quantity!(Generation, "A session generation number.");
quantity!(ReconnectCount, "A reconnect event count.");
quantity!(DropCount, "A dropped packet or queue item count.");
quantity!(KeyframeRequestCount, "A PLI keyframe request count.");

/// Identity of one viewer within a shared ingress generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewerId(u64);

impl ViewerId {
    /// Creates a viewer identity from the supervisor-owned sequence.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the supervisor-owned sequence value.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Maximum accepted HTTP body size: 128 KiB.
pub const HTTP_BODY_LIMIT: Bytes = Bytes::new(131_072);
/// Maximum decoded SDP size: 64 KiB.
pub const DECODED_SDP_LIMIT: Bytes = Bytes::new(65_536);
/// Maximum UDP datagram size.
pub const UDP_DATAGRAM_LIMIT: Bytes = Bytes::new(2_048);
/// Maximum reorder-window packet count.
pub const REORDER_WINDOW_PACKET_LIMIT: PacketCount = PacketCount::new(64);
/// Maximum reorder-window delay.
pub const REORDER_WINDOW_DELAY: DurationMillis = DurationMillis::new(50);
/// Maximum media-queue packet count.
pub const MEDIA_QUEUE_PACKET_LIMIT: PacketCount = PacketCount::new(256);
/// Maximum media-queue byte count: 512 KiB.
pub const MEDIA_QUEUE_BYTE_LIMIT: Bytes = Bytes::new(524_288);
/// Maximum distinct RTP timestamps in the media queue.
pub const MEDIA_QUEUE_TIMESTAMP_LIMIT: TimestampCount = TimestampCount::new(8);
/// Aggregate packet accounting ceiling for four independent media queues.
pub const MEDIA_QUEUE_TOTAL_PACKET_LIMIT: PacketCount = PacketCount::new(1_024);
/// Aggregate byte accounting ceiling for four independent media queues.
pub const MEDIA_QUEUE_TOTAL_BYTE_LIMIT: Bytes = Bytes::new(2_097_152);
/// Aggregate timestamp accounting ceiling for four independent media queues.
pub const MEDIA_QUEUE_TOTAL_TIMESTAMP_LIMIT: TimestampCount = TimestampCount::new(32);
/// Maximum control-queue message count.
pub const CONTROL_QUEUE_MESSAGE_LIMIT: MessageCount = MessageCount::new(32);
/// Maximum supervisor-queue message count.
pub const SUPERVISOR_QUEUE_MESSAGE_LIMIT: MessageCount = MessageCount::new(32);
/// Maximum concurrent HTTP connections.
pub const CONNECTION_LIMIT: ConnectionCount = ConnectionCount::new(8);
/// Maximum concurrent negotiations.
pub const NEGOTIATION_LIMIT: NegotiationCount = NegotiationCount::new(4);
/// Maximum active viewers.
pub const VIEWER_LIMIT: ViewerCount = ViewerCount::new(4);
/// Maximum application tasks.
pub const APPLICATION_TASK_LIMIT: TaskCount = TaskCount::new(23);
/// Socket buffer size per direction: 256 KiB.
pub const SOCKET_BUFFER_PER_DIRECTION: Bytes = Bytes::new(262_144);
/// HTTP request read timeout.
pub const HTTP_READ_TIMEOUT: DurationMillis = DurationMillis::new(2_000);
/// Upstream TCP connection timeout.
pub const UPSTREAM_TCP_CONNECT_TIMEOUT: DurationMillis = DurationMillis::new(1_000);
/// Total upstream signaling timeout.
pub const UPSTREAM_SIGNALING_TIMEOUT: DurationMillis = DurationMillis::new(2_000);
/// Downstream answer timeout.
pub const DOWNSTREAM_ANSWER_TIMEOUT: DurationMillis = DurationMillis::new(2_500);
/// Downstream ICE and DTLS connection timeout.
pub const DOWNSTREAM_CONNECT_TIMEOUT: DurationMillis = DurationMillis::new(10_000);
/// First complete IDR deadline.
pub const FIRST_COMPLETE_IDR_TIMEOUT: DurationMillis = DurationMillis::new(3_000);
/// No-media timeout.
pub const NO_MEDIA_TIMEOUT: DurationMillis = DurationMillis::new(5_000);
/// Idle grace duration.
pub const IDLE_GRACE: DurationMillis = DurationMillis::new(10_000);
/// Graceful shutdown timeout.
pub const GRACEFUL_SHUTDOWN_TIMEOUT: DurationMillis = DurationMillis::new(3_000);
/// Maximum retry attempts.
pub const RETRY_LIMIT: RetryCount = RetryCount::new(3);
/// Retry delay schedule.
pub const RETRY_DELAYS: [DurationMillis; 3] = [
    DurationMillis::new(250),
    DurationMillis::new(500),
    DurationMillis::new(1_000),
];
