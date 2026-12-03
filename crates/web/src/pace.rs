//! Keeping the simulation at a speed relative to real time.

use crate::host::Host;

/// How long a paused run waits before it looks at the speed again, in seconds (the page also
/// wakes it when it changes the speed).
const PAUSE_WAIT: f64 = 0.1;

/// Holds each read point back until its time is due, at the speed the page asks for.
///
/// A simulated time `t` is due at the wall time `wall + (t - time) / speed` from a base
/// `(wall, time)`, set at the first point and again whenever the speed changes (a pause is a
/// speed of 0). A point that is late by more than the lag limit moves the base by its lag: the
/// run goes on in real time from now instead of catching up, and the moves are added up.
#[derive(Debug, Clone)]
pub(crate) struct Pacer {
    /// The lag a point may have before the base moves, in seconds.
    lag_limit: f64,
    /// The wall time (seconds) and the simulated time the pace counts from.
    base: Option<(f64, f64)>,
    speed: f64,
    /// The lag of the last point, in seconds.
    lag: f64,
    /// The moves of the base so far, in seconds.
    shifted: f64,
}

impl Pacer {
    pub(crate) fn new(lag_limit: f64) -> Self {
        Pacer {
            lag_limit,
            base: None,
            speed: 0.0,
            lag: 0.0,
            shifted: 0.0,
        }
    }

    pub(crate) fn set_lag_limit(&mut self, lag_limit: f64) {
        self.lag_limit = lag_limit;
    }

    /// Starts over, for a new analysis.
    pub(crate) fn reset(&mut self) {
        *self = Pacer::new(self.lag_limit);
    }

    /// How late the last point was, in seconds (at most the lag limit).
    pub(crate) fn lag(&self) -> f64 {
        self.lag
    }

    /// How far the base has moved because points were too late, in seconds.
    pub(crate) fn shifted(&self) -> f64 {
        self.shifted
    }

    /// Returns when the simulated time `time` is due.
    pub(crate) fn pace(&mut self, time: f64, host: &mut dyn Host) {
        loop {
            let speed = host.speed();
            // An invalid speed pauses rather than run away.
            let speed = if speed >= 0.0 { speed } else { 0.0 };
            let now = host.now();
            let (wall, base_time) = match self.base {
                Some(base) if speed == self.speed => base,
                _ => {
                    self.speed = speed;
                    *self.base.insert((now, time))
                }
            };
            if speed == 0.0 {
                self.lag = 0.0;
                host.wait(PAUSE_WAIT);
                continue;
            }
            if speed.is_infinite() {
                self.lag = 0.0;
                return;
            }
            let ahead = wall + (time - base_time) / speed - now;
            if ahead > 0.0 {
                // Woken early by a change of the speed, this looks at it again.
                host.wait(ahead);
                continue;
            }
            self.lag = -ahead;
            if self.lag > self.lag_limit {
                self.base = Some((wall + self.lag, base_time));
                self.shifted += self.lag;
                self.lag = 0.0;
            }
            return;
        }
    }
}
