use std::sync::Arc;
use std::time::Instant;

use crate::http::{MediaError, MediaFuture, MediaSession, MediaSink};
use crate::limits::Generation;
use crate::media::GenerationSeed;
use crate::session::SupervisorClient;
use crate::session::SupervisorError;

use super::backend::SourceRegistry;

#[derive(Debug)]
pub(super) struct GatewayMediaSink {
    client: SupervisorClient,
    registry: Arc<SourceRegistry>,
}

impl GatewayMediaSink {
    pub(super) const fn new(client: SupervisorClient, registry: Arc<SourceRegistry>) -> Self {
        Self { client, registry }
    }
}

impl MediaSink for GatewayMediaSink {
    fn ready(&self) -> MediaFuture<'_> {
        Box::pin(async move {
            let mut viewer = self.client.connect().await.map_err(|error| match error {
                SupervisorError::ViewerConflict => MediaError::ViewerConflict,
                SupervisorError::QueueFull
                | SupervisorError::Stopped
                | SupervisorError::Session(_)
                | SupervisorError::TaskLimit
                | SupervisorError::InvalidTransition
                | SupervisorError::TaskJoin
                | SupervisorError::ShutdownTimeout
                | SupervisorError::ResponseDropped
                | SupervisorError::ActivationAlreadyObserved
                | SupervisorError::Signal(_) => MediaError::Unavailable,
            })?;
            let generation = viewer
                .wait_active()
                .await
                .map_err(|_error| MediaError::Unavailable)?;
            let viewer_id = viewer.viewer_id();
            let source = self
                .registry
                .source(generation, viewer_id)
                .await
                .ok_or(MediaError::Unavailable)?;
            Ok(MediaSession::from_source(
                generation,
                source.codecs(),
                generation_seed(generation),
                Box::new(source),
                Box::new(viewer),
            ))
        })
    }
}

fn generation_seed(generation: Generation) -> GenerationSeed {
    let [byte0, byte1, byte2, byte3, _, _, _, _] = generation.get().to_le_bytes();
    GenerationSeed::new(
        u16::from_le_bytes([byte0, byte1]),
        u32::from_le_bytes([byte0, byte1, byte2, byte3]),
        Instant::now(),
    )
}
