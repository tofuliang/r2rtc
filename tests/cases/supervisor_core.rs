use std::sync::Arc;

use r2rtc::limits::Generation;
use r2rtc::metrics::{GatewayState, Metrics};
use r2rtc::session::{SessionFailure, SessionSupervisor, SupervisorError, TraceKind};

use crate::supervisor_harness::{BackendEvent, EgressAction, ScriptedBackend};

#[tokio::test(start_paused = true)]
async fn viewer_reaches_active_through_every_startup_state()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics)));
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut trace = supervisor.subscribe();

    // When
    let mut viewer = supervisor.client().connect().await?;
    let generation = viewer.wait_active().await?;

    // Then
    assert_eq!(generation, Generation::new(1));
    assert_eq!(metrics.snapshot().state, GatewayState::Active);
    assert_eq!(metrics.snapshot().active_viewers.get(), 1);
    assert_eq!(metrics.snapshot().socket_count.get(), 2);
    let mut states = Vec::new();
    while let Ok(event) = trace.try_recv() {
        if event.kind == TraceKind::Transition {
            states.push(event.state);
        }
    }
    assert_eq!(
        states,
        [
            GatewayState::ReservingConsumer,
            GatewayState::StartingIngress,
            GatewayState::NegotiatingEgress,
            GatewayState::Active,
        ]
    );
    viewer.disconnect().await?;
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn one_viewer_negotiation_failure_does_not_stop_active_siblings()
-> Result<(), Box<dyn std::error::Error>> {
    // Given: four viewers share one ingress and only the first egress negotiation fails.
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [],
        [
            EgressAction::Failure(SessionFailure::NegotiationFailed),
            EgressAction::Success,
            EgressAction::Success,
            EgressAction::Success,
        ],
    ));
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let client = supervisor.client();
    let mut viewers = Vec::new();
    for _ in 0..4 {
        viewers.push(client.connect().await?);
    }

    // When: every viewer observes its independent activation outcome.
    let (first_viewer, siblings) = viewers
        .split_first_mut()
        .ok_or("viewer fixture unexpectedly empty")?;
    let first = first_viewer.wait_active().await;
    for viewer in siblings {
        viewer.wait_active().await?;
    }

    // Then: only the failed viewer is removed and all siblings remain active.
    assert!(matches!(
        first,
        Err(SupervisorError::Session(SessionFailure::NegotiationFailed))
    ));
    assert_eq!(metrics.snapshot().state, GatewayState::Active);
    assert_eq!(metrics.snapshot().active_viewers.get(), 3);
    for viewer in viewers.into_iter().skip(1) {
        viewer.disconnect().await?;
    }
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn four_simultaneous_reservations_share_one_ingress_and_fifth_is_rejected()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics)));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let client = supervisor.client();
    let requests = [
        client.begin_connect()?,
        client.begin_connect()?,
        client.begin_connect()?,
        client.begin_connect()?,
    ];
    let fifth = client.begin_connect()?;

    // When
    let mut viewers = Vec::new();
    for request in requests {
        viewers.push(request.wait().await?);
    }
    let rejection = fifth.wait().await;
    let event = events.recv().await?;

    // Then
    assert!(matches!(rejection, Err(SupervisorError::ViewerConflict)));
    assert_eq!(event, BackendEvent::Start { retry: 0 });
    assert_eq!(backend.start_calls(), 1);
    for viewer in &mut viewers {
        viewer.wait_active().await?;
    }
    assert_eq!(backend.negotiate_calls(), 4);
    assert_eq!(metrics.snapshot().active_viewers.get(), 4);
    for viewer in viewers {
        viewer.disconnect().await?;
    }
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn thirty_third_command_is_rejected_without_queue_growth()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics))),
    )?;
    let client = supervisor.client();
    let mut queued = Vec::new();
    for _ in 0..32 {
        queued.push(client.begin_connect()?);
    }

    // When
    let rejection = client.begin_connect();

    // Then
    assert!(matches!(rejection, Err(SupervisorError::QueueFull)));
    assert_eq!(metrics.snapshot().supervisor_queue_messages.get(), 32);
    drop(queued);
    supervisor.shutdown().await?;
    assert_eq!(metrics.snapshot().supervisor_queue_messages.get(), 0);
    assert_eq!(metrics.snapshot().application_tasks.get(), 0);
    Ok(())
}
