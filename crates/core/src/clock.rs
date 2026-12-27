//! Host wall time and process-local elapsed time are separate from exchange
//! timestamps. Compare freshness only within one monotonic clock lifetime.
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClockReading {
    pub unix_micros: u64,
    pub monotonic_micros: u64,
}

impl ClockReading {
    pub fn age_since(&self, received: Self) -> Result<u64, String> {
        self.monotonic_micros
            .checked_sub(received.monotonic_micros)
            .ok_or_else(|| "monotonic clock went backwards".into())
    }
}

pub trait Clock {
    fn now(&self) -> Result<ClockReading, String>;
}

#[derive(Clone, Debug)]
pub struct LiveClock {
    start: Instant,
}

impl Default for LiveClock {
    fn default() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Clock for LiveClock {
    fn now(&self) -> Result<ClockReading, String> {
        ClockReading::from_times(SystemTime::now(), self.start.elapsed())
    }
}

impl ClockReading {
    fn from_times(wall: SystemTime, elapsed: Duration) -> Result<Self, String> {
        let unix = wall.duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?;
        Ok(Self {
            unix_micros: u64::try_from(unix.as_micros()).map_err(|_| "wall clock overflow")?,
            monotonic_micros: u64::try_from(elapsed.as_micros())
                .map_err(|_| "monotonic clock overflow")?,
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct SimClock {
    current: ClockReading,
}

impl SimClock {
    pub fn new(unix_micros: u64) -> Self {
        Self {
            current: ClockReading {
                unix_micros,
                monotonic_micros: 0,
            },
        }
    }

    pub fn advance_to(&mut self, unix_micros: u64) -> Result<(), String> {
        let elapsed = unix_micros
            .checked_sub(self.current.unix_micros)
            .ok_or("simulation clock went backwards")?;
        let monotonic_micros = self
            .current
            .monotonic_micros
            .checked_add(elapsed)
            .ok_or("simulation clock overflow")?;
        self.current = ClockReading {
            unix_micros,
            monotonic_micros,
        };
        Ok(())
    }
}

impl Clock for SimClock {
    fn now(&self) -> Result<ClockReading, String> {
        Ok(self.current)
    }
}

#[cfg(test)]
#[path = "../tests/unit/clock.rs"]
mod tests;
