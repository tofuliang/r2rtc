use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use r2rtc::metrics::{GatewayState, Metrics};
use r2rtc::session::{SessionSupervisor, TraceEvent, TraceKind};
use tokio::sync::broadcast::error::TryRecvError;

use crate::supervisor_harness::{IngressAction, ScriptedBackend};

#[tokio::test(start_paused = true)]
async fn hung_peer_is_cancelled_and_all_owned_tasks_are_joined()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::new(
        Arc::clone(&metrics),
        [IngressAction::Pending],
        [],
    ));
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let _viewer = supervisor.client().connect().await?;

    // When
    supervisor.shutdown().await?;

    // Then
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.state, GatewayState::Idle);
    assert_eq!(snapshot.active_viewers.get(), 0);
    assert_eq!(snapshot.application_tasks.get(), 0);
    assert_eq!(snapshot.socket_count.get(), 0);
    assert_eq!(snapshot.supervisor_queue_messages.get(), 0);
    Ok(())
}

#[tokio::test]
async fn real_sigterm_uses_the_joined_shutdown_path() -> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics))),
    )?;
    let shutdown = tokio::spawn(supervisor.shutdown_on_signal());
    tokio::task::yield_now().await;

    // When
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(std::process::id().to_string())
        .status()?;
    let result = tokio::time::timeout(Duration::from_secs(3), shutdown).await??;

    // Then
    assert!(status.success());
    result?;
    assert_eq!(metrics.snapshot().application_tasks.get(), 0);
    assert_eq!(metrics.snapshot().state, GatewayState::Idle);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn one_hundred_cycles_leave_no_viewer_task_socket_or_queue_growth()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics)));
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut trace = supervisor.subscribe();
    drain_trace(&mut trace)?;

    // When
    for _ in 0..100 {
        let mut viewer = supervisor.client().connect().await?;
        viewer.wait_active().await?;
        viewer.disconnect().await?;
        drain_trace(&mut trace)?;
    }
    tokio::time::advance(Duration::from_secs(10)).await;
    loop {
        let event = trace.recv().await?;
        let expired = event.kind == TraceKind::IdleTimerExpired;
        if expired {
            break;
        }
    }
    drain_trace(&mut trace)?;
    supervisor.shutdown().await?;
    drain_trace(&mut trace)?;

    // Then
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.state, GatewayState::Idle);
    assert_eq!(snapshot.active_viewers.get(), 0);
    assert_eq!(snapshot.application_tasks.get(), 0);
    assert_eq!(snapshot.socket_count.get(), 0);
    assert_eq!(snapshot.supervisor_queue_messages.get(), 0);
    assert_eq!(backend.start_calls(), 1);
    assert_eq!(backend.negotiate_calls(), 100);
    assert_eq!(backend.dropped_peers(), 101);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn repeated_supervisor_shutdown_returns_to_zero_baseline()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());

    // When
    for _ in 0..10 {
        let supervisor = SessionSupervisor::spawn(
            Arc::clone(&metrics),
            Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics))),
        )?;
        supervisor.shutdown().await?;
    }

    // Then
    assert_eq!(metrics.snapshot().application_tasks.get(), 0);
    assert_eq!(metrics.snapshot().supervisor_queue_messages.get(), 0);
    Ok(())
}

fn drain_trace(
    trace: &mut tokio::sync::broadcast::Receiver<TraceEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    loop {
        match trace.try_recv() {
            Ok(_) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => return Ok(()),
            Err(error @ TryRecvError::Lagged(_)) => return Err(Box::new(error)),
        }
    }
}
