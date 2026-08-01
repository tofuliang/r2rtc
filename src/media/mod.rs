//! Typed RTP packets, feedback, and deterministic generation mapping.

mod feedback;
mod h264;
mod mapper;
mod packet;
mod queue;
mod queue_accounting;
mod queue_policy;
mod reorder;

pub use feedback::{
    EgressFeedback, FeedbackCoalescer, FeedbackError, FeedbackEvent, FeedbackTrigger,
    UpstreamKeyframeRequest,
};
pub use mapper::{GenerationConfig, GenerationSeed, MapperError, RtpGenerationMapper};
pub use packet::{
    AcceptedIngressPacket, DynamicPayloadType, IngressPacket, IngressRtpHeader, MappedPacket,
    PayloadTypeError,
};
pub use queue::{MediaQueue, QueueError, QueueOutcome, QueuedFrame};
pub use reorder::{PacketContinuity, ReorderBatch, ReorderError, ReorderOutput, RtpReorderBuffer};

#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct FeedbackMailbox {
    pending: std::sync::Mutex<Option<UpstreamKeyframeRequest>>,
    wake: tokio::sync::Notify,
}

#[cfg(test)]
impl FeedbackMailbox {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn record(&self, request: UpstreamKeyframeRequest) -> Result<(), FeedbackError> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_error| FeedbackError::Unavailable)?;
        *pending = Some(match *pending {
            Some(existing) if existing.generation() != request.generation() => {
                return Err(FeedbackError::GenerationMismatch {
                    active: existing.generation(),
                    observed: request.generation(),
                });
            }
            Some(existing)
                if existing.kind() == EgressFeedback::Fir
                    || request.kind() == EgressFeedback::Fir =>
            {
                UpstreamKeyframeRequest::new(request.generation(), EgressFeedback::Fir)
            }
            Some(_) | None => request,
        });
        drop(pending);
        self.wake.notify_one();
        Ok(())
    }

    pub(crate) async fn recv(&self) -> Result<UpstreamKeyframeRequest, FeedbackError> {
        loop {
            let notified = self.wake.notified();
            let request = self
                .pending
                .lock()
                .map_err(|_error| FeedbackError::Unavailable)?
                .take();
            if let Some(request) = request {
                return Ok(request);
            }
            notified.await;
        }
    }
}
