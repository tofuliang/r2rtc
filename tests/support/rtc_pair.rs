use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Once;
use std::time::{Duration, Instant};

use str0m::net::{Receive, Transmit};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcError};

const STEP: Duration = Duration::from_millis(10);

#[derive(Debug)]
#[doc = "One side of a deterministic in-memory RTC connection."]
pub struct LocalRtc {
    #[doc = "The underlying sans-I/O RTC state machine."]
    pub rtc: Rtc,
    #[doc = "The deterministic clock used to drive this peer."]
    pub now: Instant,
    #[doc = "Application events emitted by the peer."]
    pub events: Vec<Event>,
    outbound: VecDeque<Transmit>,
}

impl LocalRtc {
    #[doc = "Creates a local RTC peer at the supplied deterministic time."]
    pub const fn new(rtc: Rtc, now: Instant) -> Self {
        Self {
            rtc,
            now,
            events: Vec::new(),
            outbound: VecDeque::new(),
        }
    }

    #[doc = "Adds a host UDP candidate and drains resulting outputs."]
    pub fn add_candidate(&mut self, address: SocketAddr) -> Result<(), RtcError> {
        let candidate = Candidate::host(address, "udp")?;
        self.rtc.add_local_candidate(candidate);
        self.drain()
    }

    #[doc = "Drains outputs until the RTC requests its next timeout."]
    pub fn drain(&mut self) -> Result<(), RtcError> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(timeout) => {
                    let tick = self
                        .now
                        .checked_add(STEP)
                        .ok_or_else(|| RtcError::RemoteSdp("test clock overflow".to_owned()))?;
                    self.now = if timeout == self.now {
                        tick
                    } else {
                        tick.min(timeout)
                    };
                    return Ok(());
                }
                Output::Transmit(transmit) => self.outbound.push_back(transmit),
                Output::Event(event) => self.events.push(event),
            }
        }
    }

    #[doc = "Removes the next outbound datagram."]
    pub fn pop_outbound(&mut self) -> Option<Transmit> {
        self.outbound.pop_front()
    }

    #[doc = "Delivers explicit datagram bytes to this peer."]
    pub fn receive_bytes(
        &mut self,
        now: Instant,
        transmit: &Transmit,
        contents: &[u8],
    ) -> Result<(), RtcError> {
        self.rtc.handle_input(Input::Receive(
            now,
            Receive {
                proto: transmit.proto,
                source: transmit.source,
                destination: transmit.destination,
                contents: contents.try_into()?,
            },
        ))?;
        self.drain()
    }

    #[doc = "Advances this peer to a timeout instant."]
    pub fn timeout(&mut self, now: Instant) -> Result<(), RtcError> {
        self.rtc.handle_input(Input::Timeout(now))?;
        self.drain()
    }

    #[doc = "Delivers an outbound datagram from the opposite peer."]
    pub fn receive(&mut self, now: Instant, transmit: &Transmit) -> Result<(), RtcError> {
        let contents = transmit.contents.to_vec();
        self.receive_bytes(now, transmit, &contents)
    }
}

#[doc = "Installs the configured process-wide crypto provider once."]
pub fn init_crypto() {
    static INIT: Once = Once::new();
    INIT.call_once(|| str0m::crypto::from_feature_flags().install_process_default());
}

#[doc = "Advances one deterministic connection step between two peers."]
pub fn progress(left: &mut LocalRtc, right: &mut LocalRtc) -> Result<(), RtcError> {
    let now = left.now.min(right.now);
    if let Some(transmit) = left.outbound.pop_front() {
        right.receive(now, &transmit)?;
    } else if let Some(transmit) = right.outbound.pop_front() {
        left.receive(now, &transmit)?;
    } else if left.now <= right.now {
        left.timeout(left.now)?;
    } else {
        right.timeout(right.now)?;
    }
    Ok(())
}

#[doc = "Drives two peers until connected or the deadline expires."]
pub fn connect(
    left: &mut LocalRtc,
    right: &mut LocalRtc,
    deadline: Duration,
) -> Result<(), RtcError> {
    let start = left.now.min(right.now);
    while !(left.rtc.is_connected() && right.rtc.is_connected()) {
        progress(left, right)?;
        if left.now.max(right.now).saturating_duration_since(start) > deadline {
            return Err(RtcError::RemoteSdp(
                "local peer connection timed out".to_owned(),
            ));
        }
    }
    Ok(())
}

#[doc = "Returns the deterministic left-peer loopback address."]
pub fn left_address() -> SocketAddr {
    SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 40_000)
}

#[doc = "Returns the deterministic right-peer loopback address."]
pub fn right_address() -> SocketAddr {
    SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 40_001)
}
