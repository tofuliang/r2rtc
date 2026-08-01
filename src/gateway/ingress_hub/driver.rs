use std::sync::Weak;
use std::sync::atomic::Ordering;

use tokio::sync::watch;

use crate::media::IngressPacket;
use crate::webrtc::{EncodedPacketSource, IngressControls};

use super::IngressState;

pub(super) async fn run<T, S>(
    generation: crate::limits::Generation,
    mut source: S,
    state: Weak<IngressState>,
    mut shutdown: watch::Receiver<bool>,
    _task_lease: T,
) where
    T: Send + 'static,
    S: EncodedPacketSource,
{
    loop {
        let controls = IngressControls {
            shutdown: &mut shutdown,
        };
        let packet = match source.drive(controls).await {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(
                    generation = generation.get(),
                    error = ?error,
                    "cam_app ingress media driver failed"
                );
                break;
            }
        };
        let Some(state) = state.upgrade() else {
            break;
        };
        fanout(&state, &packet);
    }
    if let Some(state) = state.upgrade() {
        state.stop();
    }
}

pub(super) fn fanout(state: &IngressState, packet: &IngressPacket) {
    let Ok(mut registry) = state.registry.lock() else {
        return;
    };
    registry.subscribers.retain(|_viewer_id, subscriber| {
        match subscriber.packets.try_send(packet.clone()) {
            Ok(()) => true,
            Err(tokio::sync::mpsc::error::TrySendError::Full(_packet)) => {
                subscriber.recovery.store(true, Ordering::SeqCst);
                true
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_packet)) => false,
        }
    });
}
