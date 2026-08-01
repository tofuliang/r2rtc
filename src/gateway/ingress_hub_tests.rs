use super::*;
use crate::media::IngressRtpHeader;
use crate::webrtc::{EncodedPacketSource, IngressControls, PacketFuture};
use std::sync::atomic::AtomicUsize;
use std::time::Instant;
use tokio::sync::Notify;

#[test]
fn full_subscriber_drops_only_its_newest_packet() {
    // Given: one full subscriber and one empty sibling subscriber.
    let (shutdown, _shutdown_rx) = watch::channel(false);
    let (slow_tx, slow_rx) = mpsc::channel(FANOUT_CAPACITY);
    let (fast_tx, mut fast_rx) = mpsc::channel(FANOUT_CAPACITY);
    let slow_recovery = Arc::new(AtomicBool::new(false));
    let fast_recovery = Arc::new(AtomicBool::new(false));
    let packet = IngressPacket::new(
        IngressRtpHeader::new(96, 1, 1, 1, true),
        Arc::from([0x65, 0x01]),
        Instant::now(),
    );
    for _ in 0..FANOUT_CAPACITY {
        assert!(slow_tx.try_send(packet.clone()).is_ok());
    }
    let state = IngressState {
        codecs: Vec::new(),
        registry: Mutex::new(IngressRegistry {
            running: true,
            subscribers: BTreeMap::from([
                (
                    ViewerId::new(1),
                    Subscriber {
                        packets: slow_tx,
                        recovery: Arc::clone(&slow_recovery),
                    },
                ),
                (
                    ViewerId::new(2),
                    Subscriber {
                        packets: fast_tx,
                        recovery: Arc::clone(&fast_recovery),
                    },
                ),
            ]),
        }),
        shutdown,
        task: Mutex::new(None),
    };

    // When: the ingress owner fans out one additional packet without awaiting capacity.
    fanout(&state, &packet);

    // Then: only the full subscriber enters recovery and the sibling receives immediately.
    assert!(slow_recovery.load(Ordering::SeqCst));
    assert!(!fast_recovery.load(Ordering::SeqCst));
    assert!(fast_rx.try_recv().is_ok());
    assert_eq!(slow_rx.len(), FANOUT_CAPACITY);
}

#[test]
fn stopped_hub_rejects_subscription_without_inserting_a_receiver() {
    // Given: a hub whose owner has atomically transitioned to stopped.
    let hub = test_hub();
    hub.inner.stop();

    // When: a viewer races in after that transition.
    let result = hub.subscribe(ViewerId::new(7));

    // Then: no silent receiver is returned or retained.
    assert!(matches!(result, Err(MediaError::Unavailable)));
    assert_eq!(hub.inner.subscriber_count(), 0);
}

#[tokio::test]
async fn shared_ingress_observes_explicit_stop_without_consuming_packets()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a subscribed source whose packet receiver remains untouched.
    let hub = test_hub();
    let source = hub.subscribe(ViewerId::new(8))?;
    let closed = source.closed();

    // When: the ingress owner explicitly stops.
    hub.inner.stop();

    // Then: the independently owned closure future completes without next_packet.
    tokio::time::timeout(std::time::Duration::from_millis(100), closed).await?;
    Ok(())
}

#[tokio::test]
async fn shared_ingress_observes_natural_source_termination_without_consuming_packets()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a subscribed source and an ingress driver that terminates naturally.
    let hub = test_hub();
    let source = hub.subscribe(ViewerId::new(9))?;
    let closed = source.closed();

    // When: the source owner reaches its normal terminal result.
    run(
        hub.generation,
        FinishedSource,
        Arc::downgrade(&hub.inner),
        hub.inner.shutdown.subscribe(),
        (),
    )
    .await;

    // Then: closure is observable without polling next_packet.
    tokio::time::timeout(std::time::Duration::from_millis(100), closed).await?;
    Ok(())
}

#[tokio::test]
async fn source_drive_completes_before_shutdown_is_observed()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: a source drive that has accepted work and paused while applying its output.
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let applied = Arc::new(AtomicBool::new(false));
    let source = BlockingSource {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        applied: Arc::clone(&applied),
    };
    let hub = test_hub();
    let owner = tokio::spawn(run(
        hub.generation,
        source,
        Arc::downgrade(&hub.inner),
        hub.inner.shutdown.subscribe(),
        (),
    ));
    started.notified().await;

    // When: shutdown arrives while the selected output is still being applied.
    let _result = hub.inner.shutdown.send(true);
    tokio::task::yield_now().await;

    // Then: the owner is not externally cancelled and completes the accepted output first.
    assert!(!owner.is_finished());
    release.notify_one();
    owner.await?;
    assert!(applied.load(Ordering::SeqCst));
    Ok(())
}

#[tokio::test]
async fn stop_and_join_waits_for_the_ingress_task_to_release_its_lease()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: an ingress task holding a resource lease until it observes shutdown.
    let hub = test_hub();
    let released = Arc::new(AtomicUsize::new(0));
    let lease = DropCounter(Arc::clone(&released));
    let mut shutdown = hub.inner.shutdown.subscribe();
    let task = tokio::spawn(async move {
        let _lease = lease;
        let _result = shutdown.wait_for(|stopped| *stopped).await;
    });
    *hub.inner
        .task
        .lock()
        .map_err(|_error| std::io::Error::other("task owner lock poisoned"))? = Some(task);

    // When: normal lifecycle shutdown explicitly stops and joins the ingress owner.
    hub.stop_and_join().await?;

    // Then: the joined task has released its lease before shutdown returns.
    assert_eq!(released.load(Ordering::SeqCst), 1);
    Ok(())
}

fn test_hub() -> IngressHub {
    IngressHub::new_for_test(Generation::new(1))
}

#[derive(Debug)]
struct BlockingSource {
    started: Arc<Notify>,
    release: Arc<Notify>,
    applied: Arc<AtomicBool>,
}

#[derive(Debug)]
struct FinishedSource;

impl EncodedPacketSource for FinishedSource {
    fn drive<'a>(
        &'a mut self,
        _controls: IngressControls<'a>,
    ) -> PacketFuture<'a, Result<Option<IngressPacket>, crate::webrtc::CamAppIngressError>> {
        Box::pin(async { Ok(None) })
    }
}

impl EncodedPacketSource for BlockingSource {
    fn drive<'a>(
        &'a mut self,
        _controls: IngressControls<'a>,
    ) -> PacketFuture<'a, Result<Option<IngressPacket>, crate::webrtc::CamAppIngressError>> {
        Box::pin(async move {
            self.started.notify_one();
            self.release.notified().await;
            self.applied.store(true, Ordering::SeqCst);
            Ok(None)
        })
    }
}

#[derive(Debug)]
struct DropCounter(Arc<AtomicUsize>);

impl Drop for DropCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
