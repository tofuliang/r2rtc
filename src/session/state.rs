use crate::metrics::GatewayState;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum SupervisorState {
    #[default]
    Idle,
    ReservingConsumer,
    StartingIngress,
    NegotiatingEgress,
    Active,
    IdleGrace,
    Stopping,
}

impl SupervisorState {
    pub(crate) const fn gateway(self) -> GatewayState {
        match self {
            Self::Idle => GatewayState::Idle,
            Self::ReservingConsumer => GatewayState::ReservingConsumer,
            Self::StartingIngress => GatewayState::StartingIngress,
            Self::NegotiatingEgress => GatewayState::NegotiatingEgress,
            Self::Active => GatewayState::Active,
            Self::IdleGrace => GatewayState::IdleGrace,
            Self::Stopping => GatewayState::Stopping,
        }
    }

    pub(crate) const fn permits(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Idle | Self::IdleGrace, Self::ReservingConsumer)
                | (
                    Self::ReservingConsumer,
                    Self::StartingIngress | Self::NegotiatingEgress | Self::Stopping,
                )
                | (
                    Self::StartingIngress,
                    Self::NegotiatingEgress | Self::Stopping
                )
                | (
                    Self::NegotiatingEgress,
                    Self::Active | Self::IdleGrace | Self::Stopping
                )
                | (Self::Active, Self::IdleGrace | Self::Stopping)
                | (Self::IdleGrace, Self::Stopping)
                | (Self::Stopping, Self::Idle)
        )
    }
}
