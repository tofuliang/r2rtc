#![forbid(unsafe_code)]
#![doc = "Single-owner supervisor lifecycle contracts."]

#[path = "cases/supervisor_core.rs"]
mod supervisor_core;
#[path = "cases/supervisor_failures.rs"]
mod supervisor_failures;
#[path = "support/supervisor_harness.rs"]
#[doc = "Deterministic supervisor lifecycle fixtures."]
pub mod supervisor_harness;
#[path = "cases/supervisor_idle.rs"]
mod supervisor_idle;
#[path = "cases/supervisor_panics.rs"]
mod supervisor_panics;
#[path = "cases/supervisor_shutdown.rs"]
mod supervisor_shutdown;
