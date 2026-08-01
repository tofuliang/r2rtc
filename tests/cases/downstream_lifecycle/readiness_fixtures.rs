use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use r2rtc::http::{MediaError, MediaFuture, MediaSession, MediaSink};
use tokio::sync::{Mutex, Semaphore, mpsc};

#[derive(Debug)]
pub(super) struct PendingSink {
    pub(super) cancelled: Arc<AtomicBool>,
}

impl MediaSink for PendingSink {
    fn ready(&self) -> MediaFuture<'_> {
        let cancelled = Arc::clone(&self.cancelled);
        Box::pin(async move {
            let _guard = CancelProbe(cancelled);
            std::future::pending().await
        })
    }
}

#[derive(Debug)]
pub(super) struct CancelProbe(Arc<AtomicBool>);

impl Drop for CancelProbe {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub(super) struct GatedSink {
    pub(super) calls: Arc<AtomicUsize>,
    pub(super) entered: mpsc::Sender<()>,
    pub(super) release: Arc<Semaphore>,
    pub(super) session: Mutex<Option<MediaSession>>,
}

impl MediaSink for GatedSink {
    fn ready(&self) -> MediaFuture<'_> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered
                .send(())
                .await
                .map_err(|_| MediaError::Unavailable)?;
            self.release
                .acquire()
                .await
                .map_err(|_| MediaError::Unavailable)?
                .forget();
            self.session
                .lock()
                .await
                .take()
                .ok_or(MediaError::Unavailable)
        })
    }
}
