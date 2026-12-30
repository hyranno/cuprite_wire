//! Running a closure over a list of cases in parallel.
//!
//! [`run_cases`] and [`run_cases_named`] are for cases that are not samples of the tolerances of one netlist
//! ([`Samples`](crate::spice::variation::Samples)): loads, supply voltages, the time of a fault, or anything
//! else the circuit or its test bench is built from.

use std::{
    any::Any,
    error::Error,
    fmt,
    num::NonZeroUsize,
    panic::{self, AssertUnwindSafe},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// Runs `run` on each of `cases` in parallel, and collects the results in the order of the cases.
///
/// `run` builds the circuit of a case, simulates it and returns what to check. The cases run on as
/// many threads as [`std::thread::available_parallelism`]; the number of ngspice processes is also
/// limited over the whole process ([`Ngspice::run`](crate::spice::Ngspice::run)). No cases give no
/// results.
///
/// The [`Debug`] text of a case tells which one failed: a tuple with a `&str` gives it a name. For cases
/// without `Debug`, such as those with closures or parts, use [`run_cases_named`].
///
/// ```
/// # fn simulate(load: f64) -> Result<f64, String> { Ok(5.0 - 0.1 * load) }
/// use cuprite_wire::spice::run_cases;
///
/// let cases = [("no load", 0.0), ("full load", 3.0)];
/// let outputs = run_cases(&cases, |(_, load)| simulate(*load))?;
/// for ((name, _), output) in cases.iter().zip(&outputs) {
///     assert!(*output > 4.5, "{output} V at {name}");
/// }
/// # Ok::<_, Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
/// The error of the first case (by index) `run` failed on, with the case. The cases not started yet
/// are not run after a failure.
///
/// # Panics
/// If `run` panics: the panic is raised again with the case in its message.
#[track_caller]
pub fn run_cases<C, T, E, F>(cases: &[C], run: F) -> Result<Vec<T>, CaseError<E>>
where
    C: Sync + fmt::Debug,
    T: Send,
    E: Send,
    F: Fn(&C) -> Result<T, E> + Sync,
{
    run_cases_named(cases, |case| format!("{case:?}"), run)
}

/// [`run_cases`] with the name of a case from `name` instead of its [`Debug`] text, which the case then
/// does not need: it may have closures or parts.
///
/// ```
/// # fn simulate(load: f64) -> Result<f64, String> { Ok(5.0 - 0.1 * load) }
/// use cuprite_wire::spice::run_cases_named;
///
/// struct Case {
///     name: &'static str,
///     load: fn(f64) -> f64,
/// }
/// let cases = [
///     Case { name: "constant current", load: |_| 3.0 },
///     Case { name: "resistor", load: |supply| supply / 4.0 },
/// ];
/// let outputs = run_cases_named(&cases, |case| case.name, |case| simulate((case.load)(12.0)))?;
/// assert_eq!(outputs.len(), 2);
/// # Ok::<_, Box<dyn std::error::Error>>(())
/// ```
///
/// `name` is called only for a case that failed.
///
/// # Errors
/// As [`run_cases`].
///
/// # Panics
/// As [`run_cases`].
#[track_caller]
pub fn run_cases_named<'a, C, N, T, E, F>(
    cases: &'a [C],
    name: impl Fn(&'a C) -> N,
    run: F,
) -> Result<Vec<T>, CaseError<E>>
where
    C: Sync,
    N: fmt::Display,
    T: Send,
    E: Send,
    F: Fn(&C) -> Result<T, E> + Sync,
{
    match run_indexed(cases.len(), None, |index| run(&cases[index])) {
        Ok(results) => Ok(results),
        Err((index, failure)) => {
            let case = name(&cases[index]).to_string();
            match failure {
                Failure::Error(error) => Err(CaseError { index, case, error }),
                Failure::Panic(message) => panic!("case #{index} `{case}` panicked: {message}"),
            }
        }
    }
}

/// A case [`run_cases`] or [`run_cases_named`] failed on, with the error of its closure.
#[derive(Debug)]
#[non_exhaustive]
pub struct CaseError<E> {
    /// The index of the case in the list.
    pub index: usize,
    /// The [`Debug`] text of the case, or its name from [`run_cases_named`].
    pub case: String,
    /// The error of the closure.
    pub error: E,
}

impl<E: fmt::Display> fmt::Display for CaseError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let CaseError { index, case, error } = self;
        write!(f, "case #{index} `{case}` failed: {error}")
    }
}

/// For any error that displays, so that `?` takes a `CaseError` of a
/// `Box<dyn Error + Send + Sync>` (which is not an [`Error`] itself); the message includes the
/// error, which is not given as the source.
impl<E: fmt::Debug + fmt::Display> Error for CaseError<E> {}

/// Why the closure of [`run_indexed`] gave no result.
pub(crate) enum Failure<E> {
    /// It returned an error.
    Error(E),
    /// It panicked, with this message.
    Panic(String),
}

/// Runs `run` on the indices below `count`, on `threads` threads ([`available_parallelism`] by
/// default), and gives the results in order, or the first failure by index with its index. No index is
/// started after a failure. A single thread is that of the caller.
pub(crate) fn run_indexed<T: Send, E: Send>(
    count: usize,
    threads: Option<NonZeroUsize>,
    run: impl Fn(usize) -> Result<T, E> + Sync,
) -> Result<Vec<T>, (usize, Failure<E>)> {
    let threads = threads
        .unwrap_or_else(available_parallelism)
        .get()
        .min(count);
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let work = || {
        let mut done = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= count {
                break;
            }
            let outcome = match panic::catch_unwind(AssertUnwindSafe(|| run(index))) {
                Ok(result) => result.map_err(Failure::Error),
                Err(payload) => Err(Failure::Panic(panic_message(&*payload).to_string())),
            };
            if outcome.is_err() {
                failed.store(true, Ordering::Relaxed);
            }
            done.push((index, outcome));
        }
        done
    };
    let mut outcomes = if threads <= 1 {
        work()
    } else {
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().expect("the panics are caught"))
                .collect()
        })
    };
    outcomes.sort_by_key(|(index, _)| *index);
    outcomes
        .into_iter()
        .map(|(index, outcome)| outcome.map_err(|failure| (index, failure)))
        .collect()
}

/// [`std::thread::available_parallelism`], or 1 if it is not known.
pub(crate) fn available_parallelism() -> NonZeroUsize {
    std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN)
}

/// The message of a panic, if it has one.
fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread, time::Duration};

    #[test]
    fn test_order() {
        // The first cases end last.
        let cases: Vec<u64> = (0..12).collect();
        let results = run_cases(&cases, |i| {
            thread::sleep(Duration::from_millis(12 - i));
            Ok::<_, ()>(i * 10)
        });
        let expected: Vec<u64> = (0..12).map(|i| i * 10).collect();
        assert_eq!(results.unwrap(), expected);
    }

    #[test]
    fn test_no_case_and_one_case() {
        let none: [u32; 0] = [];
        let results = run_cases(&none, |_| -> Result<(), ()> { panic!("not called") });
        assert_eq!(results.unwrap(), []);
        // One case runs on the thread of the caller.
        let results = run_cases(&[1], |_| Ok::<_, ()>(thread::current().id()));
        assert_eq!(results.unwrap(), [thread::current().id()]);
    }

    #[test]
    fn test_runs_in_parallel() {
        // Neither closure returns before both run.
        let both = Barrier::new(2);
        let threads = NonZeroUsize::new(2);
        let results = run_indexed(2, threads, |i| {
            both.wait();
            Ok::<_, ()>(i)
        });
        assert!(results.is_ok_and(|results| results == [0, 1]));
    }

    #[test]
    fn test_error() {
        let cases = [("no load", 0.0), ("full load", 3.0), ("overload", 5.0)];
        let error = run_cases(
            &cases,
            |(_, load)| {
                if *load > 1.0 { Err("too low") } else { Ok(()) }
            },
        )
        .unwrap_err();
        assert_eq!((error.index, error.error), (1, "too low"));
        assert_eq!(
            error.to_string(),
            "case #1 `(\"full load\", 3.0)` failed: too low"
        );
    }

    #[test]
    fn test_nothing_starts_after_a_failure() {
        let started = AtomicUsize::new(0);
        let result = run_indexed(10, Some(NonZeroUsize::MIN), |i| {
            started.fetch_add(1, Ordering::Relaxed);
            if i == 2 { Err(()) } else { Ok(()) }
        });
        assert!(matches!(result, Err((2, Failure::Error(())))));
        assert_eq!(started.into_inner(), 3);
    }

    #[test]
    #[should_panic(expected = "case #1 `(\"full load\", 3.0)` panicked: 4.4 V")]
    fn test_panic() {
        let cases = [("no load", 0.0), ("full load", 3.0)];
        let _ = run_cases(&cases, |(_, load)| -> Result<(), ()> {
            assert!(*load < 1.0, "{} V", 4.4);
            Ok(())
        });
    }

    /// Cases without `Debug`, named by a borrowed and by an owned text.
    #[test]
    fn test_named() {
        struct Case {
            name: String,
            load: Box<dyn Fn() -> f64 + Sync>,
        }
        let case = |name: &str, load: f64| Case {
            name: name.into(),
            load: Box::new(move || load),
        };
        let cases = [case("no load", 0.0), case("full load", 3.0)];
        let loads = run_cases_named(&cases, |case| &case.name, |case| Ok::<_, ()>((case.load)()));
        assert_eq!(loads.unwrap(), [0.0, 3.0]);
        let run = |case: &Case| {
            if (case.load)() > 1.0 {
                Err("too low")
            } else {
                Ok(())
            }
        };
        let error = run_cases_named(&cases, |case| case.name.to_uppercase(), run).unwrap_err();
        assert_eq!(error.to_string(), "case #1 `FULL LOAD` failed: too low");
    }

    #[test]
    #[should_panic(expected = "case #0 `full load` panicked: 4.4 V")]
    fn test_named_panic() {
        let _ = run_cases_named(
            &[()],
            |()| "full load",
            |()| -> Result<(), ()> { panic!("4.4 V") },
        );
    }

    #[test]
    fn test_error_with_question_mark() {
        fn f() -> Result<(), Box<dyn Error>> {
            run_cases(&[1], |_| {
                Err::<(), Box<dyn Error + Send + Sync>>("no".into())
            })?;
            Ok(())
        }
        assert_eq!(f().unwrap_err().to_string(), "case #0 `1` failed: no");
    }
}
