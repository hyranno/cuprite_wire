//! The limit on the ngspice processes that run at the same time.

use std::{
    ffi::OsStr,
    io,
    num::NonZeroUsize,
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
};

use crate::spice::cases::available_parallelism;

/// The environment variable with the number of ngspice processes that may run at the same time.
const MAX_RUNS_VAR: &str = "CUPRITE_WIRE_MAX_RUNS";

/// The runs of all threads of this process.
pub(crate) static RUNS: RunSlots = RunSlots::new();

/// The limit [`MAX_RUNS_VAR`] sets, or the number of CPUs.
///
/// # Errors
/// If the variable is not a number from 1.
pub(crate) fn max_runs() -> io::Result<NonZeroUsize> {
    parse_max_runs(std::env::var_os(MAX_RUNS_VAR).as_deref())
}

/// The limit for the `value` of [`MAX_RUNS_VAR`]; an empty one is as good as none.
fn parse_max_runs(value: Option<&OsStr>) -> io::Result<NonZeroUsize> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(available_parallelism());
    };
    value
        .to_str()
        .and_then(|value| value.trim().parse().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the environment variable {MAX_RUNS_VAR} is {value:?}, not a number of runs \
                     from 1"
                ),
            )
        })
}

/// Counts the runs in progress.
#[derive(Debug)]
pub(crate) struct RunSlots {
    running: Mutex<usize>,
    ended: Condvar,
}

impl RunSlots {
    const fn new() -> Self {
        RunSlots {
            running: Mutex::new(0),
            ended: Condvar::new(),
        }
    }

    /// Waits until fewer than `limit` runs are in progress, and counts one until the result is
    /// dropped. A thread must not take a second one while it holds one.
    pub(crate) fn take(&self, limit: NonZeroUsize) -> RunSlot<'_> {
        let mut running = self
            .ended
            .wait_while(self.running(), |running| *running >= limit.get())
            .unwrap_or_else(PoisonError::into_inner);
        *running += 1;
        RunSlot { slots: self }
    }

    fn running(&self) -> MutexGuard<'_, usize> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A run in progress, counted in its [`RunSlots`].
#[derive(Debug)]
#[must_use]
pub(crate) struct RunSlot<'a> {
    slots: &'a RunSlots,
}

impl Drop for RunSlot<'_> {
    fn drop(&mut self) {
        *self.slots.running() -= 1;
        // All, as the limits of the waiting threads may differ if the variable was changed.
        self.slots.ended.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        panic::{AssertUnwindSafe, catch_unwind},
        sync::atomic::{AtomicUsize, Ordering},
        thread,
        time::Duration,
    };

    #[test]
    fn test_limit() {
        let slots = RunSlots::new();
        let limit = NonZeroUsize::new(3).unwrap();
        let (inside, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        thread::scope(|scope| {
            for _ in 0..12 {
                scope.spawn(|| {
                    let _slot = slots.take(limit);
                    most.fetch_max(inside.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(5));
                    inside.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        let most = most.into_inner();
        assert!((1..=3).contains(&most), "{most}");
        assert_eq!(*slots.running(), 0);
    }

    #[test]
    fn test_slot_of_a_panic() {
        let slots = RunSlots::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _slot = slots.take(NonZeroUsize::MIN);
            panic!("in a run");
        }));
        assert!(result.is_err());
        // Would wait forever if the slot was not given back.
        drop(slots.take(NonZeroUsize::MIN));
    }

    #[test]
    fn test_parse_max_runs() {
        let parse = |value: &str| parse_max_runs(Some(OsStr::new(value)));
        assert_eq!(parse("4").unwrap().get(), 4);
        assert_eq!(parse_max_runs(None).unwrap(), available_parallelism());
        assert_eq!(parse("").unwrap(), available_parallelism());
        for value in ["0", "-1", "all", "2.5"] {
            assert_eq!(
                parse(value).unwrap_err().to_string(),
                format!(
                    "the environment variable CUPRITE_WIRE_MAX_RUNS is \"{value}\", not a number of \
                     runs from 1"
                )
            );
        }
    }
}
