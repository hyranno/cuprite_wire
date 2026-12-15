//! Running a deck again with other simulator options when it does not converge.

use crate::spice::{
    SimOptions, Simulation, SimulationError, SpiceDeck, simulation::keep_runs,
    temp_dir::remove_kept,
};

/// Runs `deck` with `run`, and then with each of `options` until it converges: see
/// [`Simulator::run_retrying`](crate::spice::Simulator::run_retrying) and
/// [`SpiceDeck::run_retrying_by`].
#[track_caller]
pub(crate) fn run_retrying(
    mut run: impl FnMut(&SpiceDeck) -> Result<Simulation, SimulationError>,
    deck: &SpiceDeck,
    options: &[SimOptions],
) -> Result<Simulation, SimulationError> {
    assert!(
        options.iter().all(|options| !options.is_empty()),
        "a retry without options would run the deck that did not converge again"
    );
    let mut first = match run(deck) {
        Err(error) if error.is_convergence() => error,
        result => return result,
    };
    for (i, options) in options.iter().enumerate() {
        match run(&deck.clone().options(options.clone())) {
            Ok(mut simulation) => {
                log::warn!(
                    "ngspice converged only with `{options}` (retry {}): check that the results \
                     are still accurate enough",
                    i + 1
                );
                discard(&first);
                simulation.set_retry_options(options.clone());
                return Ok(simulation);
            }
            Err(error) if error.is_convergence() => discard(&error),
            // Other options do not help, and this mistake is the one to correct.
            Err(error) => {
                discard(&first);
                return Err(error);
            }
        }
    }
    if let SimulationError::Ngspice { retries, .. } = &mut first {
        *retries = options.to_vec();
    }
    Err(first)
}

/// Removes the run directory of a failed run that is not returned, unless the runs are kept.
fn discard(error: &SimulationError) {
    if let SimulationError::Ngspice { dir, .. } = error {
        if keep_runs() {
            log::info!("kept the run directory {}", dir.display());
        } else {
            remove_kept(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, path::PathBuf};

    use super::*;
    use crate::{
        spice::{IndependentSource, Ngspice, temp_dir::TempDir},
        test_parts::deck_of,
    };

    const TOO_SMALL: &str = "doAnalyses: TRAN:  Timestep too small; time = 1e-06, timestep = \
        1.25e-18: trouble with node \"1\"\ntran simulation(s) aborted\n";
    const NO_VECTOR: &str = "Error: no such vector x\n";

    /// Runs a deck with `options` on a simulator that fails with each of `logs` in turn: the
    /// result, the decks that ran and the run directories.
    fn failing(
        logs: &[&str],
        options: &[SimOptions],
    ) -> (SimulationError, Vec<String>, Vec<PathBuf>) {
        let runs = RefCell::new((Vec::new(), Vec::new()));
        let run = |deck: &SpiceDeck| {
            let (decks, dirs) = &mut *runs.borrow_mut();
            let dir = TempDir::new("sim").unwrap().keep();
            let log = logs[decks.len()].to_string();
            decks.push(deck.to_string());
            dirs.push(dir.clone());
            Err(SimulationError::Ngspice {
                log,
                dir,
                retries: Vec::new(),
            })
        };
        let error = run_retrying(run, &deck(), options).unwrap_err();
        let (decks, dirs) = runs.into_inner();
        (error, decks, dirs)
    }

    fn deck() -> SpiceDeck {
        let source = IndependentSource::voltage(1.0);
        deck_of(&crate::spice::tests::rc_filter_bench(source)).options(SimOptions::new().itl4(20))
    }

    fn options() -> [SimOptions; 2] {
        [SimOptions::new().itl4(50), SimOptions::new().reltol(1e-2)]
    }

    /// Without a success, the error is the one of the deck as it is, with the options tried.
    #[test]
    fn test_no_retry_converges() {
        let (error, decks, dirs) = failing(&[TOO_SMALL; 3], &options());
        // The options of a retry come last, so that they win, and do not add up.
        assert!(!decks[0].contains("itl4=50"), "{}", decks[0]);
        let itl4 = [".options itl4=20", ".options itl4=50"].map(|line| decks[1].find(line));
        assert!(itl4[0].is_some() && itl4[0] < itl4[1], "{}", decks[1]);
        assert!(decks[2].contains("reltol=0.01"), "{}", decks[2]);
        assert!(!decks[2].contains("itl4=50"), "{}", decks[2]);

        assert!(error.is_convergence());
        let message = error.to_string();
        assert!(
            message.contains(
                "\n  did not converge either with:\n    .options itl4=50\n    .options reltol=0.01\n"
            ),
            "{message}"
        );
        let SimulationError::Ngspice { dir, retries, .. } = error else {
            panic!("{message}");
        };
        assert_eq!(retries, options());
        assert_eq!(dir, dirs[0]);
        assert!(dir.is_dir());
        if !keep_runs() {
            assert!(!dirs[1].exists() && !dirs[2].exists());
        }
        for dir in dirs {
            let _ = std::fs::remove_dir(dir);
        }
    }

    /// A mistake in the deck is returned at once, also when only a retry gets that far.
    #[test]
    fn test_other_errors_are_not_retried() {
        for logs in [&[NO_VECTOR][..], &[TOO_SMALL, NO_VECTOR]] {
            let (error, decks, dirs) = failing(logs, &options());
            assert_eq!(decks.len(), logs.len());
            let SimulationError::Ngspice { log, dir, retries } = error else {
                panic!("{error}");
            };
            assert_eq!(log, NO_VECTOR);
            assert_eq!(&dir, dirs.last().unwrap());
            assert!(dir.is_dir());
            assert_eq!(retries, []);
            for dir in dirs {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }

    #[test]
    #[should_panic(expected = "a retry without options")]
    fn test_empty_options() {
        let _ = run_retrying(
            |deck| Ngspice::default().run(deck),
            &deck(),
            &[SimOptions::new()],
        );
    }
}
