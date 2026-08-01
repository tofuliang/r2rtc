use std::future::Future;
use std::pin::Pin;

use tokio::sync::watch;

use crate::media::IngressPacket;

use super::CamAppIngressError;

/// Cancellation-aware future returned by the encoded packet boundary.
pub type PacketFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Cancellation-safe control inputs owned by one ingress drive operation.
pub struct IngressControls<'a> {
    pub(crate) shutdown: &'a mut watch::Receiver<bool>,
}

impl std::fmt::Debug for IngressControls<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IngressControls")
            .finish_non_exhaustive()
    }
}

/// Narrow authenticated opaque RTP source consumed by the media assembly.
pub trait EncodedPacketSource: std::fmt::Debug + Send {
    /// Drives `CamApp` reads until a packet or normal shutdown is observed.
    fn drive<'a>(
        &'a mut self,
        controls: IngressControls<'a>,
    ) -> PacketFuture<'a, Result<Option<IngressPacket>, CamAppIngressError>>;
}
