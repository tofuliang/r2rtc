#![forbid(unsafe_code)]
#![doc = "Bounded RTP reorder and frame-aware media queue contracts."]

#[path = "support/media_queue_fixture.rs"]
#[doc = "Packet, reorder, and queue fixtures."]
pub mod media_queue_fixture;

#[path = "support/queue_high_water.rs"]
#[doc = "Runtime queue high-water validation."]
pub mod queue_high_water;

#[path = "support/rtp_fixture.rs"]
#[doc = "Shared deterministic RTP fixture corpus."]
pub mod rtp_fixture;

#[path = "cases/media_queue_capacity.rs"]
mod capacity_cases;

#[path = "cases/media_queue_generation.rs"]
mod generation_cases;

#[path = "cases/media_queue_h264.rs"]
mod h264_cases;

#[path = "cases/media_queue_reorder.rs"]
mod reorder_cases;

#[path = "cases/media_queue_recovery.rs"]
mod recovery_cases;

#[path = "cases/media_queue_slow_consumer.rs"]
mod slow_consumer_cases;
