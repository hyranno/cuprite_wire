//! What the panel needs from the page: the functions of `js/library.js`, linked into the module
//! for `wasm32-unknown-emscripten`.

/// A reading of the panel, handed to the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Sample<'a> {
    /// The simulated time, in seconds.
    pub(crate) time: f64,
    /// The voltages of the pins, in the order of the names given to [`Host::begin`].
    pub(crate) reads: &'a [f64],
    /// How late the point was, in seconds.
    pub(crate) lag: f64,
    /// How far the pace has moved because points were too late, in seconds.
    pub(crate) shifted: f64,
}

/// The page, as the panel sees it. Times are in seconds.
pub(crate) trait Host {
    /// Starts a run: tells the page the names of the controls and of the readings, and the read
    /// interval. `values` holds the initial values of the controls, and gets the values to start
    /// with (those the page set before the run).
    fn begin(&mut self, controls: &[String], reads: &[String], interval: f64, values: &mut [f64]);
    /// The speed the page asks for: simulated time over wall time, 0 to pause, infinite for as
    /// fast as possible.
    fn speed(&mut self) -> f64;
    /// The wall time, from any origin.
    fn now(&mut self) -> f64;
    /// Waits `seconds`, or less if the page changes the speed meanwhile.
    fn wait(&mut self, seconds: f64);
    /// Hands a reading to the page, and gets the values of the controls.
    fn exchange(&mut self, sample: &Sample<'_>, values: &mut [f64]);
}

/// The page of the Web Worker running the module (`js/worker.js`).
#[cfg(target_os = "emscripten")]
pub(crate) fn page() -> Box<dyn Host> {
    Box::new(js::Page)
}

/// Panics: there is no page outside WebAssembly.
#[cfg(not(target_os = "emscripten"))]
#[track_caller]
pub(crate) fn page() -> Box<dyn Host> {
    panic!("a WebPanel runs only in WebAssembly (wasm32-unknown-emscripten)")
}

#[cfg(target_os = "emscripten")]
mod js {
    use super::{Host, Sample};

    // Defined in js/library.js; the worker gives them the shared memory with the page.
    unsafe extern "C" {
        fn cuprite_web_begin(
            names: *const u8,
            names_len: usize,
            interval: f64,
            values: *mut f64,
            count: usize,
            error: *mut u8,
            error_capacity: usize,
        ) -> usize;
        fn cuprite_web_speed() -> f64;
        fn cuprite_web_now() -> f64;
        fn cuprite_web_wait(seconds: f64);
        fn cuprite_web_exchange(
            time: f64,
            reads: *const f64,
            reads_len: usize,
            lag: f64,
            shifted: f64,
            values: *mut f64,
            count: usize,
        );
    }

    pub(super) struct Page;

    /// The version of this crate and the names, as JSON. The names are names of pins: ASCII
    /// letters, digits and `_`.
    fn names_json(controls: &[String], reads: &[String]) -> String {
        let list = |names: &[String]| {
            let quoted: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
            format!("[{}]", quoted.join(","))
        };
        format!(
            "{{\"version\":\"{}\",\"controls\":{},\"reads\":{}}}",
            env!("CARGO_PKG_VERSION"),
            list(controls),
            list(reads)
        )
    }

    impl Host for Page {
        fn begin(
            &mut self,
            controls: &[String],
            reads: &[String],
            interval: f64,
            values: &mut [f64],
        ) {
            let names = names_json(controls, reads);
            let mut error = [0u8; 1024];
            // SAFETY: the function reads `names_len` bytes, writes `count` values, and writes at
            // most `error_capacity` bytes of `error`, returning the length of the message in it
            // (less than the capacity).
            let length = unsafe {
                cuprite_web_begin(
                    names.as_ptr(),
                    names.len(),
                    interval,
                    values.as_mut_ptr(),
                    values.len(),
                    error.as_mut_ptr(),
                    error.len(),
                )
            };
            if length > 0 {
                let message = String::from_utf8_lossy(&error[..length.min(error.len())]);
                panic!("the page cannot start the run: {message}");
            }
        }

        fn speed(&mut self) -> f64 {
            // SAFETY: no arguments.
            unsafe { cuprite_web_speed() }
        }

        fn now(&mut self) -> f64 {
            // SAFETY: no arguments.
            unsafe { cuprite_web_now() }
        }

        fn wait(&mut self, seconds: f64) {
            // SAFETY: no pointers.
            unsafe { cuprite_web_wait(seconds) }
        }

        fn exchange(&mut self, sample: &Sample<'_>, values: &mut [f64]) {
            // SAFETY: the function reads `reads_len` values and writes `count` values.
            unsafe {
                cuprite_web_exchange(
                    sample.time,
                    sample.reads.as_ptr(),
                    sample.reads.len(),
                    sample.lag,
                    sample.shifted,
                    values.as_mut_ptr(),
                    values.len(),
                );
            }
        }
    }
}
