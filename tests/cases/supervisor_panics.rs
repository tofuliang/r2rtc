use std::sync::Arc;
use std::time::Duration;

use r2rtc::metrics::{GatewayState, Metrics};
use r2rtc::session::{SessionFailure, SessionSupervisor, SupervisorError, TraceKind};

use crate::supervisor_harness::{
    BackendEvent, EgressAction, IngressAction, PanicPhase, ScriptedBackend,
};

#[tokio::test(start_paused = true)]
async fn ingress_panic_is_typed_and_reuses_the_supervisor_after_cleanup()
-> Result<(), Box<dyn std::error::Error>> {
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [
            IngressAction::Panic,
            IngressAction::Success { healthy: true },
        ],
        [],
    ));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut trace = supervisor.subscribe();

    let mut failed = supervisor.client().connect().await?;
    assert_eq!(events.recv().await?, BackendEvent::Start { retry: 0 });
    assert_eq!(
        events.recv().await?,
        BackendEvent::Panic {
            phase: PanicPhase::Ingress,
        }
    );
    assert!(matches!(
        failed.wait_active().await,
        Err(SupervisorError::TaskJoin)
    ));
    failed.disconnect().await?;
    wait_for_trace(&mut trace, TraceKind::CleanupComplete).await?;
    assert_session_baseline(&metrics, 1);

    let mut recovered = supervisor.client().connect().await?;
    recovered.wait_active().await?;
    recovered.disconnect().await?;
    supervisor.shutdown().await?;
    assert_session_baseline(&metrics, 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn retry_and_negotiation_panics_use_the_same_terminal_cleanup()
-> Result<(), Box<dyn std::error::Error>> {
    let scenarios = [
        (
            vec![
                IngressAction::Failure(SessionFailure::IngressUnavailable),
                IngressAction::Panic,
            ],
            Vec::new(),
            Duration::from_millis(250),
            PanicPhase::Ingress,
        ),
        (
            vec![IngressAction::Success { healthy: true }],
            vec![EgressAction::Panic],
            Duration::ZERO,
            PanicPhase::Egress,
        ),
    ];

    for (ingress, egress, advance, phase) in scenarios {
        let metrics = Arc::new(Metrics::new());
        let backend = Arc::new(ScriptedBackend::new(Arc::clone(&metrics), ingress, egress));
        let mut events = backend.subscribe();
        let supervisor = SessionSupervisor::spawn(
            Arc::clone(&metrics),
            Arc::<ScriptedBackend>::clone(&backend),
        )?;
        let mut trace = supervisor.subscribe();
        let mut viewer = supervisor.client().connect().await?;
        if !advance.is_zero() {
            tokio::time::advance(advance).await;
        }
        wait_for_backend_panic(&mut events, phase).await?;
        assert!(matches!(
            viewer.wait_active().await,
            Err(SupervisorError::TaskJoin)
        ));
        viewer.disconnect().await?;
        wait_for_trace(&mut trace, TraceKind::CleanupComplete).await?;
        assert_session_baseline(&metrics, 1);
        supervisor.shutdown().await?;
        assert_session_baseline(&metrics, 0);
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn viewer_cancel_racing_cancel_drop_panic_joins_every_owned_task()
-> Result<(), Box<dyn std::error::Error>> {
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [IngressAction::PanicOnCancel],
        [],
    ));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut trace = supervisor.subscribe();
    let viewer = supervisor.client().connect().await?;
    wait_for_backend_event(
        &mut events,
        BackendEvent::PanicArmed {
            phase: PanicPhase::Ingress,
        },
    )
    .await?;

    tokio::time::timeout(Duration::from_secs(3), viewer.disconnect()).await??;
    wait_for_trace(&mut trace, TraceKind::CleanupComplete).await?;
    assert_session_baseline(&metrics, 1);
    supervisor.shutdown().await?;
    assert_session_baseline(&metrics, 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn viewer_cancel_racing_egress_drop_panic_releases_upstream()
-> Result<(), Box<dyn std::error::Error>> {
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [],
        [EgressAction::PanicOnCancel],
    ));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut trace = supervisor.subscribe();
    let viewer = supervisor.client().connect().await?;
    wait_for_backend_event(
        &mut events,
        BackendEvent::PanicArmed {
            phase: PanicPhase::Egress,
        },
    )
    .await?;

    tokio::time::timeout(Duration::from_secs(3), viewer.disconnect()).await??;
    wait_for_trace(&mut trace, TraceKind::CleanupComplete).await?;
    assert_session_baseline(&metrics, 1);
    supervisor.shutdown().await?;
    assert_session_baseline(&metrics, 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn shutdown_racing_hung_cancel_drop_panic_is_typed_and_terminal()
-> Result<(), Box<dyn std::error::Error>> {
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [IngressAction::PanicOnCancel],
        [],
    ));
    let mut events = backend.subscribe();
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut trace = supervisor.subscribe();
    let _viewer = supervisor.client().connect().await?;
    wait_for_backend_event(
        &mut events,
        BackendEvent::PanicArmed {
            phase: PanicPhase::Ingress,
        },
    )
    .await?;

    let result = tokio::time::timeout(Duration::from_secs(3), supervisor.shutdown()).await?;
    assert!(matches!(result, Err(SupervisorError::TaskJoin)));
    wait_for_trace(&mut trace, TraceKind::ShutdownComplete).await?;
    assert_session_baseline(&metrics, 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn repeated_panics_do_not_accumulate_resources_or_stop_the_actor()
-> Result<(), Box<dyn std::error::Error>> {
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [IngressAction::Panic; 8],
        [],
    ));
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;

    for _ in 0..8 {
        let mut viewer = supervisor.client().connect().await?;
        assert!(matches!(
            viewer.wait_active().await,
            Err(SupervisorError::TaskJoin)
        ));
        viewer.disconnect().await?;
        assert_session_baseline(&metrics, 1);
    }
    supervisor.shutdown().await?;
    assert_session_baseline(&metrics, 0);
    Ok(())
}

async fn wait_for_backend_panic(
    events: &mut tokio::sync::broadcast::Receiver<BackendEvent>,
    phase: PanicPhase,
) -> Result<(), Box<dyn std::error::Error>> {
    wait_for_backend_event(events, BackendEvent::Panic { phase }).await
}

async fn wait_for_backend_event(
    events: &mut tokio::sync::broadcast::Receiver<BackendEvent>,
    expected: BackendEvent,
) -> Result<(), Box<dyn std::error::Error>> {
    loop {
        if events.recv().await? == expected {
            return Ok(());
        }
    }
}

async fn wait_for_trace(
    trace: &mut tokio::sync::broadcast::Receiver<r2rtc::session::TraceEvent>,
    expected: TraceKind,
) -> Result<(), Box<dyn std::error::Error>> {
    loop {
        if trace.recv().await?.kind == expected {
            return Ok(());
        }
    }
}

fn assert_session_baseline(metrics: &Metrics, application_tasks: u64) {
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.state, GatewayState::Idle);
    assert_eq!(snapshot.active_viewers.get(), 0);
    assert_eq!(snapshot.application_tasks.get(), application_tasks);
    assert_eq!(snapshot.socket_count.get(), 0);
    assert_eq!(snapshot.supervisor_queue_messages.get(), 0);
}
