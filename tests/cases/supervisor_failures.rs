use std::sync::Arc;
use std::time::Duration;

use r2rtc::metrics::{GatewayState, Metrics};
use r2rtc::session::{SessionFailure, SessionSupervisor, SupervisorError, TraceKind};

use crate::supervisor_harness::{BackendEvent, EgressAction, IngressAction, ScriptedBackend};

#[tokio::test(start_paused = true)]
async fn viewer_drop_cancels_pending_startup_and_joins_children()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [IngressAction::Pending],
        [],
    ));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let viewer = supervisor.client().connect().await?;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 0 });

    // When
    viewer.disconnect().await?;

    // Then
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.state, GatewayState::Idle);
    assert_eq!(snapshot.active_viewers.get(), 0);
    assert_eq!(snapshot.socket_count.get(), 0);
    assert_eq!(snapshot.application_tasks.get(), 1);
    supervisor.shutdown().await?;
    assert_eq!(metrics.snapshot().application_tasks.get(), 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn viewer_drop_cancels_pending_negotiation_and_releases_upstream()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [],
        [EgressAction::Pending],
    ));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let viewer = supervisor.client().connect().await?;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 0 });
    assert_eq!(events.recv().await?, BackendEvent::Negotiate);

    // When
    viewer.disconnect().await?;

    // Then
    assert_eq!(metrics.snapshot().state, GatewayState::IdleGrace);
    assert_eq!(metrics.snapshot().active_viewers.get(), 0);
    assert_eq!(metrics.snapshot().socket_count.get(), 1);
    tokio::time::advance(Duration::from_secs(10)).await;
    tokio::task::yield_now().await;
    assert_eq!(metrics.snapshot().state, GatewayState::Idle);
    assert_eq!(metrics.snapshot().socket_count.get(), 0);
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn retries_use_exact_250_500_1000_millisecond_schedule()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [
            IngressAction::Failure(SessionFailure::IngressUnavailable),
            IngressAction::Failure(SessionFailure::IngressUnavailable),
            IngressAction::Failure(SessionFailure::IngressUnavailable),
            IngressAction::Success { healthy: true },
        ],
        [],
    ));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut viewer = supervisor.client().connect().await?;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 0 });

    // When
    tokio::time::advance(Duration::from_millis(249)).await;
    assert!(events.try_recv().is_err());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 1 });
    tokio::time::advance(Duration::from_millis(499)).await;
    assert!(events.try_recv().is_err());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 2 });
    tokio::time::advance(Duration::from_millis(999)).await;
    assert!(events.try_recv().is_err());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 3 });

    // Then
    assert_eq!(events.recv().await?, BackendEvent::Negotiate);
    viewer.wait_active().await?;
    assert_eq!(backend.start_calls(), 4);
    viewer.disconnect().await?;
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn viewer_drop_cancels_retry_before_next_attempt() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [IngressAction::Failure(SessionFailure::IngressUnavailable)],
        [],
    ));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut trace = supervisor.subscribe();
    let viewer = supervisor.client().connect().await?;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 0 });
    loop {
        if trace.recv().await?.kind == TraceKind::RetryScheduled {
            break;
        }
    }

    // When
    viewer.disconnect().await?;
    tokio::time::advance(Duration::from_secs(1)).await;

    // Then
    assert_eq!(backend.start_calls(), 1);
    assert!(events.try_recv().is_err());
    assert_eq!(metrics.snapshot().state, GatewayState::Idle);
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn fourth_ingress_failure_stops_without_a_fifth_attempt()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let failures = [
        IngressAction::Failure(SessionFailure::IngressUnavailable),
        IngressAction::Failure(SessionFailure::IngressUnavailable),
        IngressAction::Failure(SessionFailure::IngressUnavailable),
        IngressAction::Failure(SessionFailure::IngressUnavailable),
    ];
    let backend = Arc::new(ScriptedBackend::new(Arc::clone(&metrics), failures, []));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut viewer = supervisor.client().connect().await?;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 0 });

    // When
    tokio::time::advance(Duration::from_millis(250)).await;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 1 });
    tokio::time::advance(Duration::from_millis(500)).await;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 2 });
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 3 });
    let failure = viewer.wait_active().await;

    // Then
    assert!(matches!(
        failure,
        Err(SupervisorError::Session(SessionFailure::IngressUnavailable))
    ));
    assert_eq!(backend.start_calls(), 4);
    assert!(events.try_recv().is_err());
    viewer.disconnect().await?;
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn no_media_and_negotiation_failures_release_every_resource()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let scenarios = [
        (
            vec![IngressAction::Failure(SessionFailure::NoMedia)],
            Vec::new(),
            SessionFailure::NoMedia,
        ),
        (
            Vec::new(),
            vec![EgressAction::Failure(SessionFailure::NegotiationFailed)],
            SessionFailure::NegotiationFailed,
        ),
    ];

    // When
    for (ingress, egress, expected) in scenarios {
        let metrics = Arc::new(Metrics::new());
        let supervisor = SessionSupervisor::spawn(
            Arc::clone(&metrics),
            Arc::new(ScriptedBackend::new(Arc::clone(&metrics), ingress, egress)),
        )?;
        let mut viewer = supervisor.client().connect().await?;
        let failure = viewer.wait_active().await;

        // Then
        assert!(matches!(failure, Err(SupervisorError::Session(error)) if error == expected));
        viewer.disconnect().await?;
        if expected == SessionFailure::NegotiationFailed {
            assert_eq!(metrics.snapshot().state, GatewayState::IdleGrace);
            tokio::time::advance(Duration::from_secs(10)).await;
            tokio::task::yield_now().await;
        }
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.state, GatewayState::Idle);
        assert_eq!(snapshot.active_viewers.get(), 0);
        assert_eq!(snapshot.socket_count.get(), 0);
        assert_eq!(snapshot.supervisor_queue_messages.get(), 0);
        assert_eq!(snapshot.application_tasks.get(), 1);
        supervisor.shutdown().await?;
        assert_eq!(metrics.snapshot().application_tasks.get(), 0);
    }
    Ok(())
}
