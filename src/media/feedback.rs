use std::time::{Duration, Instant};

use thiserror::Error;

use crate::limits::Generation;

const REQUEST_WINDOW: Duration = Duration::from_secs(1);

/// A semantic keyframe request received from the downstream peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EgressFeedback {
    /// Picture Loss Indication.
    Pli,
    /// Full Intra Request.
    Fir,
}

/// A typed reason for requesting an upstream keyframe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FeedbackTrigger {
    /// A semantic request emitted by the downstream peer.
    Downstream(EgressFeedback),
    /// The first viewer needs an initial decodable picture.
    FirstViewer,
    /// Packet continuity was lost.
    ContinuityLoss,
    /// A frame-aware media queue discarded undecodable continuity.
    MediaQueueLoss,
    /// The upstream transport reconnected.
    Reconnect,
    /// The upstream media source changed SSRC generation.
    SsrcGenerationChange,
}

impl FeedbackTrigger {
    const fn required_kind(self) -> EgressFeedback {
        match self {
            Self::Downstream(kind) => kind,
            Self::FirstViewer | Self::MediaQueueLoss => EgressFeedback::Pli,
            Self::ContinuityLoss | Self::Reconnect | Self::SsrcGenerationChange => {
                EgressFeedback::Fir
            }
        }
    }
}

/// One generation-scoped feedback input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedbackEvent {
    generation: Generation,
    trigger: FeedbackTrigger,
}

impl FeedbackEvent {
    /// Creates a typed feedback event for one source generation.
    #[must_use]
    pub const fn new(generation: Generation, trigger: FeedbackTrigger) -> Self {
        Self {
            generation,
            trigger,
        }
    }
}

/// One coalesced semantic request ready for the upstream receive stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpstreamKeyframeRequest {
    generation: Generation,
    kind: EgressFeedback,
}

impl UpstreamKeyframeRequest {
    #[cfg(test)]
    pub(crate) const fn new(generation: Generation, kind: EgressFeedback) -> Self {
        Self { generation, kind }
    }

    /// Returns the source generation that owns this request.
    #[must_use]
    pub const fn generation(self) -> Generation {
        self.generation
    }

    /// Returns the semantic PLI or FIR kind.
    #[must_use]
    pub const fn kind(self) -> EgressFeedback {
        self.kind
    }
}

/// Single-owner bounded coalescer for generation-scoped keyframe requests.
#[derive(Debug)]
pub struct FeedbackCoalescer {
    active_generation: Generation,
    pending: Option<EgressFeedback>,
    last_emitted_at: Option<Instant>,
}

impl FeedbackCoalescer {
    /// Creates an empty owner for one active source generation.
    #[must_use]
    pub const fn new(active_generation: Generation) -> Self {
        Self {
            active_generation,
            pending: None,
            last_emitted_at: None,
        }
    }

    /// Coalesces one typed trigger into the single bounded pending slot.
    pub fn record(&mut self, event: FeedbackEvent) -> Result<(), FeedbackError> {
        if event.generation != self.active_generation {
            return Err(FeedbackError::GenerationMismatch {
                active: self.active_generation,
                observed: event.generation,
            });
        }
        let required = event.trigger.required_kind();
        self.pending = Some(match (self.pending, required) {
            (Some(EgressFeedback::Fir), _) | (_, EgressFeedback::Fir) => EgressFeedback::Fir,
            (Some(EgressFeedback::Pli) | None, EgressFeedback::Pli) => EgressFeedback::Pli,
        });
        Ok(())
    }

    /// Returns one request when the one-second ownership window is open.
    pub fn take_due(&mut self, now: Instant) -> Option<UpstreamKeyframeRequest> {
        let kind = self.pending?;
        let due = self.last_emitted_at.is_none_or(|last| {
            now.checked_duration_since(last)
                .is_some_and(|elapsed| elapsed >= REQUEST_WINDOW)
        });
        if !due {
            return None;
        }
        self.pending = None;
        self.last_emitted_at = Some(now);
        Some(UpstreamKeyframeRequest {
            generation: self.active_generation,
            kind,
        })
    }

    /// Clears old state, advances generation, and queues the required SSRC-change FIR.
    pub fn reset_generation(&mut self, next: Generation) -> Result<(), FeedbackError> {
        if next <= self.active_generation {
            return Err(FeedbackError::GenerationNotAdvanced {
                active: self.active_generation,
                requested: next,
            });
        }
        self.active_generation = next;
        self.pending = Some(FeedbackTrigger::SsrcGenerationChange.required_kind());
        self.last_emitted_at = None;
        Ok(())
    }

    /// Cancels the sole pending request without creating background work.
    pub const fn cancel_pending(&mut self) {
        self.pending = None;
    }
}

/// Typed feedback ownership failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum FeedbackError {
    /// An event belongs to a generation other than the active owner.
    #[error("feedback generation mismatch: active={active}, observed={observed}")]
    GenerationMismatch {
        /// Active source generation.
        active: Generation,
        /// Rejected event generation.
        observed: Generation,
    },
    /// A reset did not advance the source generation.
    #[error("feedback generation did not advance: active={active}, requested={requested}")]
    GenerationNotAdvanced {
        /// Active source generation.
        active: Generation,
        /// Rejected reset generation.
        requested: Generation,
    },
    /// The semantic mailbox lock was poisoned by a failed owner.
    #[error("feedback mailbox unavailable")]
    Unavailable,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::FeedbackMailbox;

    #[tokio::test]
    async fn fir_replaces_pli_before_the_owner_consumes_the_wakeup() -> Result<(), FeedbackError> {
        // Given: one pending PLI in the semantic feedback mailbox.
        let generation = Generation::new(1);
        let mailbox = FeedbackMailbox::new();
        mailbox.record(UpstreamKeyframeRequest {
            generation,
            kind: EgressFeedback::Pli,
        })?;

        // When: a FIR arrives before the single owner consumes the pending request.
        mailbox.record(UpstreamKeyframeRequest {
            generation,
            kind: EgressFeedback::Fir,
        })?;

        // Then: the one coalesced wakeup retains the stronger FIR semantics.
        assert_eq!(mailbox.recv().await?.kind(), EgressFeedback::Fir);
        Ok(())
    }
}
