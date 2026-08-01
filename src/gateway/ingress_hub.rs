use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::http::{MediaError, MediaPacketFuture, MediaPacketSource};
use crate::limits::{Generation, ViewerId};
use crate::media::{IngressPacket, UpstreamKeyframeRequest};
use crate::session::PeerStopError;
use crate::signaling::H264Payload;

mod driver;

#[cfg(test)]
use driver::fanout;
use driver::run;

const FANOUT_CAPACITY: usize = 256;
#[derive(Debug)]
pub(super) struct IngressHub {
    generation: Generation,
    inner: Arc<IngressState>,
}

impl IngressHub {
    pub(super) fn new<T, S>(
        generation: Generation,
        source: S,
        codecs: Vec<H264Payload>,
        task_lease: T,
    ) -> Self
    where
        T: Send + 'static,
        S: crate::webrtc::EncodedPacketSource + 'static,
    {
        let (shutdown, shutdown_rx) = watch::channel(false);
        let inner = Arc::new(IngressState {
            codecs,
            registry: Mutex::new(IngressRegistry::running()),
            shutdown,
            task: Mutex::new(None),
        });
        let task = tokio::spawn(run(
            generation,
            source,
            Arc::downgrade(&inner),
            shutdown_rx,
            task_lease,
        ));
        if let Ok(mut owner) = inner.task.lock() {
            *owner = Some(task);
        } else {
            task.abort();
            inner.stop();
        }
        Self { generation, inner }
    }

    pub(super) const fn generation(&self) -> Generation {
        self.generation
    }

    pub(super) fn healthy(&self) -> bool {
        self.inner.healthy()
    }

    pub(super) fn subscribe(&self, viewer_id: ViewerId) -> Result<SharedIngress, MediaError> {
        let (packets, receiver) = mpsc::channel(FANOUT_CAPACITY);
        let recovery = Arc::new(AtomicBool::new(false));
        let subscriber = Subscriber {
            packets,
            recovery: Arc::clone(&recovery),
        };
        self.inner.subscribe(viewer_id, subscriber)?;
        Ok(SharedIngress {
            viewer_id,
            inner: Arc::clone(&self.inner),
            packets: receiver,
            recovery,
        })
    }

    pub(super) async fn stop_and_join(&self) -> Result<(), PeerStopError> {
        self.inner.stop();
        let task = self
            .inner
            .task
            .lock()
            .map_err(|_error| PeerStopError::TaskJoin)?
            .take();
        if let Some(task) = task {
            task.await.map_err(|_error| PeerStopError::TaskJoin)?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn new_for_test(generation: Generation) -> Self {
        let (shutdown, _shutdown_rx) = watch::channel(false);
        Self {
            generation,
            inner: Arc::new(IngressState {
                codecs: Vec::new(),
                registry: Mutex::new(IngressRegistry::running()),
                shutdown,
                task: Mutex::new(None),
            }),
        }
    }
}

#[derive(Debug)]
struct IngressState {
    codecs: Vec<H264Payload>,
    registry: Mutex<IngressRegistry>,
    shutdown: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl IngressState {
    fn healthy(&self) -> bool {
        self.registry.lock().is_ok_and(|registry| registry.running)
    }

    fn subscribe(&self, viewer_id: ViewerId, subscriber: Subscriber) -> Result<(), MediaError> {
        {
            let mut registry = self
                .registry
                .lock()
                .map_err(|_error| MediaError::Unavailable)?;
            if !registry.running {
                return Err(MediaError::Unavailable);
            }
            registry.subscribers.insert(viewer_id, subscriber);
        }
        Ok(())
    }

    fn stop(&self) {
        if let Ok(mut registry) = self.registry.lock() {
            registry.running = false;
            registry.subscribers.clear();
        }
        let _result = self.shutdown.send(true);
    }

    #[cfg(test)]
    fn subscriber_count(&self) -> usize {
        self.registry
            .lock()
            .map_or(0, |registry| registry.subscribers.len())
    }
}

#[derive(Debug)]
struct IngressRegistry {
    running: bool,
    subscribers: BTreeMap<ViewerId, Subscriber>,
}

impl IngressRegistry {
    const fn running() -> Self {
        Self {
            running: true,
            subscribers: BTreeMap::new(),
        }
    }
}

impl Drop for IngressState {
    fn drop(&mut self) {
        let _result = self.shutdown.send(true);
        if let Ok(mut task) = self.task.lock()
            && let Some(task) = task.take()
        {
            task.abort();
        }
    }
}

#[derive(Debug)]
struct Subscriber {
    packets: mpsc::Sender<IngressPacket>,
    recovery: Arc<AtomicBool>,
}

#[derive(Debug)]
pub(super) struct SharedIngress {
    viewer_id: ViewerId,
    inner: Arc<IngressState>,
    packets: mpsc::Receiver<IngressPacket>,
    recovery: Arc<AtomicBool>,
}

impl SharedIngress {
    pub(super) fn codecs(&self) -> Vec<H264Payload> {
        self.inner.codecs.clone()
    }
}

impl Drop for SharedIngress {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.inner.registry.lock() {
            registry.subscribers.remove(&self.viewer_id);
        }
    }
}

impl MediaPacketSource for SharedIngress {
    fn closed(&self) -> crate::http::MediaSourceClosedFuture {
        let mut shutdown = self.inner.shutdown.subscribe();
        Box::pin(async move {
            let _result = shutdown.wait_for(|stopped| *stopped).await;
        })
    }

    fn next_packet(&mut self) -> MediaPacketFuture<'_, Result<IngressPacket, MediaError>> {
        Box::pin(async move { self.packets.recv().await.ok_or(MediaError::Unavailable) })
    }

    fn request_keyframe(
        &mut self,
        _request: UpstreamKeyframeRequest,
    ) -> MediaPacketFuture<'_, Result<(), MediaError>> {
        Box::pin(async move { Ok(()) })
    }

    fn take_recovery(&mut self) -> bool {
        self.recovery.swap(false, Ordering::SeqCst)
    }
}

#[cfg(test)]
#[path = "ingress_hub_tests.rs"]
mod tests;
