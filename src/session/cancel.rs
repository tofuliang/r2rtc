use tokio::sync::watch;

#[derive(Clone, Debug)]
pub(super) struct Cancellation {
    root: watch::Receiver<bool>,
    phase: watch::Receiver<bool>,
    viewer: watch::Receiver<bool>,
}

impl Cancellation {
    pub(crate) const fn new(
        root: watch::Receiver<bool>,
        phase: watch::Receiver<bool>,
        viewer: watch::Receiver<bool>,
    ) -> Self {
        Self {
            root,
            phase,
            viewer,
        }
    }

    pub(crate) async fn cancelled(mut self) {
        if *self.root.borrow() || *self.phase.borrow() || *self.viewer.borrow() {
            return;
        }
        tokio::select! {
            _ = self.root.wait_for(|cancelled| *cancelled) => {}
            _ = self.phase.wait_for(|cancelled| *cancelled) => {}
            _ = self.viewer.wait_for(|cancelled| *cancelled) => {}
        }
    }
}
