use std::sync::Arc;
use std::time::Duration;

use r2rtc::limits::Generation;
use r2rtc::metrics::{GatewayState, Metrics};
use r2rtc::session::{SessionSupervisor, TraceKind};

use crate::supervisor_harness::ScriptedBackend;

#[tokio::test(start_paused = true)]
async fn reconnect_at_9999_milliseconds_reuses_healthy_upstream()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics)));
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut first = supervisor.client().connect().await?;
    assert_eq!(first.wait_active().await?, Generation::new(1));
    first.disconnect().await?;
    assert_eq!(metrics.snapshot().state, GatewayState::IdleGrace);
    assert_eq!(metrics.snapshot().socket_count.get(), 1);

    // When
    tokio::time::advance(Duration::from_millis(9_999)).await;
    let mut second = supervisor.client().connect().await?;
    let generation = second.wait_active().await?;

    // Then
    assert_eq!(generation, Generation::new(1));
    assert_eq!(backend.start_calls(), 1);
    assert_eq!(backend.negotiate_calls(), 2);
    second.disconnect().await?;
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn exactly_ten_seconds_tears_down_upstream_before_reconnect()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let backend = Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics)));
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::<ScriptedBackend>::clone(&backend),
    )?;
    let mut trace = supervisor.subscribe();
    let mut first = supervisor.client().connect().await?;
    first.wait_active().await?;
    first.disconnect().await?;

    // When
    tokio::time::advance(Duration::from_secs(10)).await;
    loop {
        if trace.recv().await?.kind == TraceKind::IdleTimerExpired {
            break;
        }
    }
    let mut second = supervisor.client().connect().await?;
    let generation = second.wait_active().await?;

    // Then
    assert_eq!(generation, Generation::new(2));
    assert_eq!(backend.start_calls(), 2);
    second.disconnect().await?;
    supervisor.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn replaced_idle_timer_cannot_tear_down_reused_generation()
-> Result<(), Box<dyn std::error::Error>> {
    // Given
    let metrics = Arc::new(Metrics::new());
    let supervisor = SessionSupervisor::spawn(
        Arc::clone(&metrics),
        Arc::new(ScriptedBackend::immediate(Arc::clone(&metrics))),
    )?;
    let mut trace = supervisor.subscribe();
    let mut first = supervisor.client().connect().await?;
    first.wait_active().await?;
    first.disconnect().await?;
    tokio::time::advance(Duration::from_millis(9_999)).await;
    let mut second = supervisor.client().connect().await?;
    second.wait_active().await?;
    second.disconnect().await?;

    // When
    tokio::time::advance(Duration::from_millis(1)).await;
    tokio::task::yield_now().await;

    // Then
    assert_eq!(metrics.snapshot().state, GatewayState::IdleGrace);
    assert_eq!(metrics.snapshot().socket_count.get(), 1);
    let mut started = Vec::new();
    while let Ok(event) = trace.try_recv() {
        if event.kind == TraceKind::IdleTimerStarted {
            started.push(event.timer);
        }
    }
    assert_eq!(started.len(), 2);
    assert_ne!(started.first(), started.get(1));
    tokio::time::advance(Duration::from_millis(9_999)).await;
    tokio::task::yield_now().await;
    assert_eq!(metrics.snapshot().state, GatewayState::Idle);
    supervisor.shutdown().await?;
    Ok(())
}
