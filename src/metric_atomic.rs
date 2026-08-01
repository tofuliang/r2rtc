use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};

use thiserror::Error;

use crate::limits::AtomicQuantity;

#[derive(Debug)]
struct AtomicValue(AtomicU64);

impl AtomicValue {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    fn load(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    fn update<E>(&self, next_value: impl Fn(u64) -> Result<u64, E>) -> Result<u64, E> {
        let mut current = self.load();
        loop {
            let next = next_value(current)?;
            match self
                .0
                .compare_exchange_weak(current, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return Ok(next),
                Err(actual) => current = actual,
            }
        }
    }

    fn add(&self, requested: u64) -> Result<u64, u64> {
        self.update(|current| current.checked_add(requested).ok_or(current))
    }

    fn add_bounded(&self, requested: u64, capacity: u64) -> Result<u64, RawAddError> {
        self.update(|current| {
            let next = current
                .checked_add(requested)
                .ok_or(RawAddError::Overflow { current })?;
            if next > capacity {
                return Err(RawAddError::CapacityExceeded { current, capacity });
            }
            Ok(next)
        })
    }

    fn subtract(&self, requested: u64) -> Result<u64, u64> {
        self.update(|current| current.checked_sub(requested).ok_or(current))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawAddError {
    Overflow { current: u64 },
    CapacityExceeded { current: u64, capacity: u64 },
}

/// A monotonically increasing atomic counter with typed values.
#[derive(Debug)]
#[non_exhaustive]
pub struct Counter<Q> {
    value: AtomicValue,
    quantity: PhantomData<fn() -> Q>,
}

impl<Q: AtomicQuantity> Counter<Q> {
    pub(crate) const fn new() -> Self {
        Self {
            value: AtomicValue::new(),
            quantity: PhantomData,
        }
    }

    /// Atomically adds a typed quantity.
    pub fn increment(&self, requested: Q) -> Result<Q, CounterError<Q>> {
        self.value
            .add(requested.into_atomic())
            .map(Q::from_atomic)
            .map_err(|current| CounterError::Overflow {
                current: Q::from_atomic(current),
                requested,
            })
    }

    /// Loads the current typed value.
    pub fn value(&self) -> Q {
        Q::from_atomic(self.value.load())
    }
}

/// Failure to update an atomic counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CounterError<Q> {
    /// The update would exceed the quantity representation.
    #[error("counter overflow: current={current}, requested={requested}")]
    Overflow {
        /// Value before the rejected update.
        current: Q,
        /// Rejected increment.
        requested: Q,
    },
}

/// A typed atomic gauge with an optional fixed capacity.
#[derive(Debug)]
#[non_exhaustive]
pub struct Gauge<Q> {
    value: AtomicValue,
    capacity: Option<u64>,
    quantity: PhantomData<fn() -> Q>,
}

impl<Q: AtomicQuantity> Gauge<Q> {
    pub(crate) fn bounded(capacity: Q) -> Self {
        Self {
            value: AtomicValue::new(),
            capacity: Some(capacity.into_atomic()),
            quantity: PhantomData,
        }
    }

    pub(crate) const fn observed() -> Self {
        Self {
            value: AtomicValue::new(),
            capacity: None,
            quantity: PhantomData,
        }
    }

    /// Atomically increases the gauge without wrapping or exceeding capacity.
    pub fn try_increment(&self, requested: Q) -> Result<Q, GaugeError<Q>> {
        let amount = requested.into_atomic();
        let result = self.capacity.map_or_else(
            || {
                self.value
                    .add(amount)
                    .map_err(|current| RawAddError::Overflow { current })
            },
            |capacity| self.value.add_bounded(amount, capacity),
        );
        result.map(Q::from_atomic).map_err(|error| match error {
            RawAddError::Overflow { current } => GaugeError::Overflow {
                current: Q::from_atomic(current),
                requested,
            },
            RawAddError::CapacityExceeded { current, capacity } => GaugeError::CapacityExceeded {
                current: Q::from_atomic(current),
                requested,
                capacity: Q::from_atomic(capacity),
            },
        })
    }

    /// Atomically decreases the gauge without underflowing.
    pub fn try_decrement(&self, requested: Q) -> Result<Q, GaugeError<Q>> {
        self.value
            .subtract(requested.into_atomic())
            .map(Q::from_atomic)
            .map_err(|current| GaugeError::Underflow {
                current: Q::from_atomic(current),
                requested,
            })
    }

    /// Loads the current typed value.
    pub fn value(&self) -> Q {
        Q::from_atomic(self.value.load())
    }

    /// Returns the fixed capacity, or `None` for observational gauges.
    pub fn capacity(&self) -> Option<Q> {
        self.capacity.map(Q::from_atomic)
    }
}

/// Failure to update an atomic gauge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum GaugeError<Q> {
    /// The update would exceed the quantity representation.
    #[error("gauge overflow: current={current}, requested={requested}")]
    Overflow {
        /// Value before the rejected update.
        current: Q,
        /// Rejected increment.
        requested: Q,
    },
    /// The update would exceed the fixed capacity.
    #[error(
        "gauge capacity exceeded: current={current}, requested={requested}, capacity={capacity}"
    )]
    CapacityExceeded {
        /// Value before the rejected update.
        current: Q,
        /// Rejected increment.
        requested: Q,
        /// Fixed gauge capacity.
        capacity: Q,
    },
    /// The update would reduce the gauge below zero.
    #[error("gauge underflow: current={current}, requested={requested}")]
    Underflow {
        /// Value before the rejected update.
        current: Q,
        /// Rejected decrement.
        requested: Q,
    },
}
