//! Running decks in the ngspice shared library (libngspice), with the `shared-ngspice` feature.
//!
//! The library is loaded at run time, so building does not need it. It keeps global state, so it
//! runs one deck at a time: runs from several threads (the tests of `cargo test`) wait for each
//! other. It is loaded for each run and unloaded after it, so that nothing a run sets (`set`,
//! `option`, ...) carries over to the next. A crash of ngspice takes the whole process down,
//! which the CLI ([`Ngspice`](crate::spice::Ngspice)) does not; prefer the CLI unless the run
//! needs the library (co-simulation with Rust models).
//!
//! For `wasm32-unknown-emscripten` (a WebAssembly module running in a browser or Node), ngspice is
//! linked statically instead: the final link of the program must include a `libngspice.a` built
//! with Emscripten. It is not unloaded after a run, so a run sees what the runs before it set; run
//! one deck per instance of the module (e.g. one per Web Worker).

use std::{
    any::Any,
    cell::{Cell, RefCell},
    ffi::{CStr, CString, c_char, c_int, c_void},
    fs, io,
    marker::PhantomData,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::{Path, PathBuf},
    ptr,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
};

#[cfg(not(target_os = "emscripten"))]
use libloading::Library;

use crate::spice::{
    SpiceDeck,
    simulation::{
        Simulation, SimulationError, Simulator, finish_run, ngbehavior_command, prepare_run_dir,
    },
    spice_path,
};

/// The deck as the library runs it, next to [`DECK_FILE`](crate::spice::simulation::DECK_FILE).
const SHARED_DECK_FILE: &str = "shared.cir";

/// The file name of the library, found in the search path of the dynamic loader.
const DEFAULT_LIBRARY: &str = if cfg!(windows) {
    "ngspice.dll"
} else if cfg!(target_os = "macos") {
    "libngspice.0.dylib"
} else {
    "libngspice.so.0"
};

/// The ngspice shared library (linked statically for `wasm32-unknown-emscripten`: see the
/// [module documentation](self)).
///
/// It runs the same deck as [`Ngspice`](crate::spice::Ngspice) and gives the same [`Simulation`]:
/// the run directory holds `deck.cir` (`ngspice -b deck.cir` there reproduces the run with the CLI)
/// and `shared.cir`, the form the library runs. That form has no `quit`, and the relative output
/// files of `wrdata`, `write` and `wrs2p` are made absolute, since the library runs in the working
/// directory of the process (`write` without a file writes `rawspice.raw` in the run directory, as
/// the CLI does). Output files of other commands (e.g. `print ... > file`) must be absolute, and
/// `wrs2p` needs a file. The compatibility mode is set with `set ngbehavior=...` before the deck is
/// read. A deck without a control block is run with `run` after it is read, as the CLI runs the
/// analyses of its dot directives.
///
/// Unlike the CLI, the library is affected by the user's `.spiceinit`: when loaded, it reads the
/// one in the working directory of the process, or else the one in the home directory.
/// ngspice offers no way to prevent this on Linux and macOS (`ngSpice_nospiceinit` works only in
/// the Windows build). When such a file may be read, the first run of the process logs a warning
/// ([`log::warn!`]) with its path.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SharedNgspice {
    /// The library file: a path, or a file name the dynamic loader searches for. Not used for
    /// `wasm32-unknown-emscripten`, where the library is linked statically.
    pub library: PathBuf,
}

impl Default for SharedNgspice {
    /// `libngspice.so.0` (`libngspice.0.dylib` on macOS, `ngspice.dll` on Windows).
    fn default() -> Self {
        SharedNgspice {
            library: DEFAULT_LIBRARY.into(),
        }
    }
}

impl SharedNgspice {
    /// Uses the library `library` (a path, or a file name the dynamic loader searches for).
    pub fn new(library: impl Into<PathBuf>) -> Self {
        SharedNgspice {
            library: library.into(),
        }
    }

    /// Runs the deck in a new temporary directory.
    ///
    /// The library is loaded for the run and unloaded after it: the variables and options a run
    /// sets do not carry over to the next run.
    ///
    /// The commands of the background thread (`bg_run`, `bg_halt`, ...) are not supported: the run
    /// would end, and the circuit be removed, while the analysis goes on.
    ///
    /// A model of a co-simulation cannot run a deck with the library in its
    /// [`step`](crate::spice::cosim::DeviceModel::step): the library is busy with the run the model
    /// is in. In the same thread that is an error; a model waiting for another thread that runs one
    /// waits forever. [`Ngspice`](crate::spice::Ngspice) can be used there.
    ///
    /// # Errors
    /// [`SimulationError::SharedLibrary`] if the library cannot be loaded or used, the deck has
    /// a `bg_*` command or the library is running a deck in this thread already,
    /// [`SimulationError::Ngspice`] if ngspice reports an error, and [`SimulationError::Io`] if
    /// the run directory cannot be prepared.
    pub fn run(&self, deck: &SpiceDeck) -> Result<Simulation, SimulationError> {
        self.run_session(deck, None)
    }

    /// [`SharedNgspice::run`], passing the data of the run to `session` as it progresses.
    /// A panic in `session` is resumed after the run.
    pub(crate) fn run_session(
        &self,
        deck: &SpiceDeck,
        session: Option<&mut dyn Session>,
    ) -> Result<Simulation, SimulationError> {
        if let Some(command) = deck.background_command() {
            return Err(SimulationError::SharedLibrary(format!(
                "the control command {command:?} is not supported: a run waits for its commands, \
                 not for the background thread"
            )));
        }
        if RunLock::held_by_this_thread() {
            return Err(SimulationError::SharedLibrary(
                "the library is in a run of this thread already, and runs one deck at a time: a \
                 model of a co-simulation cannot run another deck with it (`Ngspice` can)"
                    .to_string(),
            ));
        }
        let dir = prepare_run_dir(deck)?;
        // ngspice takes the rest of a command line as it is, quotes included.
        let deck_path = dir.join(SHARED_DECK_FILE);
        if deck_path
            .to_str()
            .is_none_or(|path| path.contains(|c: char| c.is_whitespace() || c == '"'))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the run directory {} cannot be written in a command of ngspice",
                    dir.display()
                ),
            )
            .into());
        }
        fs::write(&deck_path, deck.for_shared_library(&dir))?;

        warn_user_spiceinit();
        let running = RunLock::take();
        lock(&OUTPUT).clear();
        let loaded = Loaded::load(&self.library)?;
        EXITED.store(false, Ordering::SeqCst);
        let mode = ngbehavior_command(deck);
        let source = format!("source {}", spice_path(&deck_path));
        // Without a control block the CLI runs the analyses of the dot directives; `source` only
        // loads the circuit.
        let commands = [mode.as_str(), source.as_str()]
            .into_iter()
            .chain((!deck.has_control()).then_some("run"));
        let active = session.map(|session| Active::start(session, loaded.set_breakpoint));
        let status = commands
            .map(|command| loaded.command(command))
            .find(|status| !matches!(status, Ok(0)) || EXITED.load(Ordering::SeqCst))
            .unwrap_or(Ok(0));
        let panic = active.and_then(ActiveGuard::finish);
        let log = std::mem::take(&mut *lock(&OUTPUT));
        let exited = EXITED.load(Ordering::SeqCst);
        #[cfg_attr(
            target_os = "emscripten",
            expect(clippy::drop_non_drop, reason = "the linked library is not unloaded")
        )]
        drop(loaded);
        drop(running);
        if let Some(panic) = panic {
            resume_unwind(panic);
        }
        let succeeded = status? == 0;
        finish_run(deck.analyses(), dir, log, succeeded && !exited)
    }
}

/// Logs a warning, once per process, if the library may read a `.spiceinit` of the user. The home
/// directory is taken from `HOME`, whereas ngspice takes it from the user database.
#[cfg(not(any(windows, target_os = "emscripten")))]
fn warn_user_spiceinit() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let cwd = std::env::current_dir().ok();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if let Some(path) = user_spiceinit(cwd.as_deref(), home.as_deref()) {
            log::warn!(
                "the ngspice shared library may read {}, which can change the results (the ngspice \
                 program, run by Ngspice, does not read it)",
                path.display()
            );
        }
    });
}

/// The Windows build would also look elsewhere, and Emscripten has no user.
#[cfg(any(windows, target_os = "emscripten"))]
fn warn_user_spiceinit() {}

/// The `.spiceinit` the library reads when it is loaded: the one in the working directory, or else
/// the one in the home directory.
#[cfg(not(any(windows, target_os = "emscripten")))]
fn user_spiceinit(cwd: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    [cwd, home]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(".spiceinit"))
        .find(|path| path.exists())
}

/// Receives the data of a run as it progresses: the callbacks of the shared library, called in
/// the thread running the deck.
pub(crate) trait Session {
    /// A plot (the results of an analysis, e.g. `tran1`, `op1`) starts. `vectors` are the names of
    /// its vectors (node voltages are named by the node, in lowercase: `/out`, `xu1.d`), in the
    /// order of the values passed to [`Session::accepted`].
    ///
    /// It is called at the first point of the plot, after [`Session::prepare_plot`].
    fn begin_plot(&mut self, plot_type: &str, vectors: &[String]);
    /// A plot is about to start: called before the operating point of the analysis is computed, with
    /// the sources as they are then.
    fn prepare_plot(&mut self, plot_type: &str);
    /// A point of the plot has been accepted. `values` are the real parts of the vectors.
    /// `breakpoint` asks ngspice to put a time point at the given time.
    fn accepted(&mut self, values: &[f64], breakpoint: &mut dyn FnMut(f64));
    /// What to add to the DC value of the `EXTERNAL` voltage source `name` (in lowercase, with the
    /// path of its subcircuit instance: `v.xu1.vd_pa0`) at `time`, which may be a trial time point
    /// that is rejected later. Only a transient analysis asks for it: the others take the DC value.
    fn source(&mut self, name: &str, time: f64) -> f64;
}

/// The session of the run in progress in this thread.
struct Active {
    /// Valid while the [`ActiveGuard`] that set it lives.
    session: *mut (dyn Session + 'static),
    set_breakpoint: NgSpiceSetBkpt,
    /// The type of the plot announced by `SendInitData`, until its first point.
    pending_plot: Option<String>,
    values: Vec<f64>,
    panic: Option<Box<dyn Any + Send>>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

/// Borrows the session of [`ACTIVE`], and removes it when finished or dropped (when unwinding).
struct ActiveGuard<'s> {
    _session: PhantomData<&'s mut dyn Session>,
}

impl ActiveGuard<'_> {
    /// Removes the session; its panic, if any.
    fn finish(self) -> Option<Box<dyn Any + Send>> {
        ACTIVE.with_borrow_mut(|active| active.take().and_then(|active| active.panic))
    }
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        // Already removed if finished.
        ACTIVE.with_borrow_mut(|active| *active = None);
    }
}

impl Active {
    fn start<'s>(session: &'s mut dyn Session, set_breakpoint: NgSpiceSetBkpt) -> ActiveGuard<'s> {
        let session: *mut (dyn Session + '_) = session;
        // SAFETY: only the lifetime is erased; the guard, which borrows the session, removes the
        // pointer when it ends.
        let session: *mut (dyn Session + 'static) = unsafe { std::mem::transmute(session) };
        ACTIVE.with_borrow_mut(|active| {
            *active = Some(Active {
                session,
                set_breakpoint,
                pending_plot: None,
                values: Vec::new(),
                panic: None,
            })
        });
        ActiveGuard {
            _session: PhantomData,
        }
    }

    /// Calls `f` with the session, unless there is none in this thread or it has panicked.
    fn with<R>(f: impl FnOnce(&mut Active, &mut dyn Session) -> R) -> Option<R> {
        ACTIVE.with_borrow_mut(|active| {
            let active = active.as_mut().filter(|active| active.panic.is_none())?;
            // SAFETY: the session outlives the guard, and is used by this thread only.
            let session = unsafe { &mut *active.session };
            match catch_unwind(AssertUnwindSafe(|| f(active, session))) {
                Ok(result) => Some(result),
                Err(panic) => {
                    active.panic = Some(panic);
                    None
                }
            }
        })
    }
}

impl Simulator for SharedNgspice {
    fn run(&self, deck: &SpiceDeck) -> Result<Simulation, SimulationError> {
        SharedNgspice::run(self, deck)
    }
}

/// Held during a run: the callbacks and the state of ngspice are global.
static RUNNING: Mutex<()> = Mutex::new(());

thread_local! {
    /// Whether this thread holds [`RUNNING`].
    static RUNNING_HERE: Cell<bool> = const { Cell::new(false) };
}

/// The lock [`RUNNING`], known to the thread holding it.
struct RunLock {
    _running: MutexGuard<'static, ()>,
}

impl RunLock {
    /// Whether [`RunLock::take`] would wait for this thread itself.
    fn held_by_this_thread() -> bool {
        RUNNING_HERE.get()
    }

    /// Waits for the runs of other threads.
    fn take() -> Self {
        let running = lock(&RUNNING);
        RUNNING_HERE.set(true);
        RunLock { _running: running }
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        RUNNING_HERE.set(false);
    }
}

/// The output of ngspice since it was last cleared, one line per call of [`send_char`].
static OUTPUT: Mutex<String> = Mutex::new(String::new());
/// Set by [`controlled_exit`].
static EXITED: AtomicBool = AtomicBool::new(false);

/// A run that panicked leaves nothing the next run relies on, so a poisoned lock is used as it is.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// The callbacks and functions of `sharedspice.h` used here.
type SendChar = unsafe extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
type SendStat = unsafe extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
type ControlledExit = unsafe extern "C" fn(c_int, bool, bool, c_int, *mut c_void) -> c_int;
type BgThreadRunning = unsafe extern "C" fn(bool, c_int, *mut c_void) -> c_int;
type SendData = unsafe extern "C" fn(*mut VecValuesAll, c_int, c_int, *mut c_void) -> c_int;
type SendInitData = unsafe extern "C" fn(*mut VecInfoAll, c_int, *mut c_void) -> c_int;
type GetVsrcData = unsafe extern "C" fn(*mut f64, f64, *mut c_char, c_int, *mut c_void) -> c_int;
type NgSpiceInit = unsafe extern "C" fn(
    Option<SendChar>,
    Option<SendStat>,
    Option<ControlledExit>,
    Option<SendData>,
    Option<SendInitData>,
    Option<BgThreadRunning>,
    *mut c_void,
) -> c_int;
/// `ngSpice_Init_Sync(GetVSRCData*, GetISRCData*, GetSyncData*, int*, void*)`; the current
/// sources and the time step control are not used (null).
type NgSpiceInitSync = unsafe extern "C" fn(
    Option<GetVsrcData>,
    *mut c_void,
    *mut c_void,
    *mut c_int,
    *mut c_void,
) -> c_int;
type NgSpiceCommand = unsafe extern "C" fn(*mut c_char) -> c_int;
type NgSpiceSetBkpt = unsafe extern "C" fn(f64) -> bool;

#[repr(C)]
struct VecValues {
    name: *mut c_char,
    creal: f64,
    cimag: f64,
    is_scale: bool,
    is_complex: bool,
}

#[repr(C)]
struct VecValuesAll {
    veccount: c_int,
    vecindex: c_int,
    vecsa: *mut *mut VecValues,
}

#[repr(C)]
struct VecInfo {
    number: c_int,
    vecname: *mut c_char,
    is_real: bool,
    pdvec: *mut c_void,
    pdvecscale: *mut c_void,
}

#[repr(C)]
struct VecInfoAll {
    name: *mut c_char,
    title: *mut c_char,
    date: *mut c_char,
    type_: *mut c_char,
    veccount: c_int,
    vecs: *mut *mut VecInfo,
}

/// The identification number ngspice gives the library (`ngSpice_Init_Sync` keeps the pointer).
static IDENT: AtomicI32 = AtomicI32::new(0);

/// The functions of the library used here.
#[derive(Clone, Copy)]
struct EntryPoints {
    init: NgSpiceInit,
    init_sync: NgSpiceInitSync,
    command: NgSpiceCommand,
    set_breakpoint: NgSpiceSetBkpt,
}

impl EntryPoints {
    /// The functions of the loaded `library`.
    #[cfg(not(target_os = "emscripten"))]
    fn of(library: &Library) -> Result<Self, SimulationError> {
        // SAFETY: the types are those of `sharedspice.h` (ngspice 44).
        unsafe {
            Ok(EntryPoints {
                init: symbol::<NgSpiceInit>(library, "ngSpice_Init")?,
                init_sync: symbol::<NgSpiceInitSync>(library, "ngSpice_Init_Sync")?,
                command: symbol::<NgSpiceCommand>(library, "ngSpice_Command")?,
                set_breakpoint: symbol::<NgSpiceSetBkpt>(library, "ngSpice_SetBkpt")?,
            })
        }
    }

    /// The functions of the statically linked library.
    #[cfg(target_os = "emscripten")]
    fn linked() -> Self {
        // The declarations of `sharedspice.h` (ngspice 44), with the types above.
        unsafe extern "C" {
            fn ngSpice_Init(
                send_char: Option<SendChar>,
                send_stat: Option<SendStat>,
                controlled_exit: Option<ControlledExit>,
                send_data: Option<SendData>,
                send_init_data: Option<SendInitData>,
                bg_thread_running: Option<BgThreadRunning>,
                user: *mut c_void,
            ) -> c_int;
            fn ngSpice_Init_Sync(
                get_vsrc_data: Option<GetVsrcData>,
                get_isrc_data: *mut c_void,
                get_sync_data: *mut c_void,
                ident: *mut c_int,
                user: *mut c_void,
            ) -> c_int;
            fn ngSpice_Command(command: *mut c_char) -> c_int;
            fn ngSpice_SetBkpt(time: f64) -> bool;
        }
        EntryPoints {
            init: ngSpice_Init,
            init_sync: ngSpice_Init_Sync,
            command: ngSpice_Command,
            set_breakpoint: ngSpice_SetBkpt,
        }
    }
}

struct Loaded {
    command: NgSpiceCommand,
    set_breakpoint: NgSpiceSetBkpt,
    /// Keeps `command` valid; unloaded on drop.
    #[cfg(not(target_os = "emscripten"))]
    _library: Library,
}

impl Loaded {
    #[cfg(not(target_os = "emscripten"))]
    fn load(path: &Path) -> Result<Self, SimulationError> {
        // SAFETY: loading libngspice runs no initialization code that could break this process.
        let library = unsafe { Library::new(path.as_os_str()) }.map_err(|e| {
            SimulationError::SharedLibrary(format!("cannot load {}: {e}", path.display()))
        })?;
        let entry_points = EntryPoints::of(&library)?;
        Self::init(&entry_points)?;
        Ok(Loaded {
            command: entry_points.command,
            set_breakpoint: entry_points.set_breakpoint,
            _library: library,
        })
    }

    /// The statically linked library; `_path` is not used.
    #[cfg(target_os = "emscripten")]
    fn load(_path: &Path) -> Result<Self, SimulationError> {
        let entry_points = EntryPoints::linked();
        Self::init(&entry_points)?;
        Ok(Loaded {
            command: entry_points.command,
            set_breakpoint: entry_points.set_breakpoint,
        })
    }

    /// Initializes the library with the callbacks of this module.
    fn init(entry_points: &EntryPoints) -> Result<(), SimulationError> {
        let EntryPoints {
            init, init_sync, ..
        } = *entry_points;
        // SAFETY: the callbacks have the types ngspice expects and live as long as the process.
        let status = unsafe {
            init(
                Some(send_char),
                Some(send_stat),
                Some(controlled_exit),
                Some(send_data),
                Some(send_init_data),
                Some(bg_thread_running),
                ptr::null_mut(),
            )
        };
        // SAFETY: as above; `IDENT` lives as long as the process.
        let status = if status == 0 {
            unsafe {
                init_sync(
                    Some(get_vsrc_data),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    IDENT.as_ptr(),
                    ptr::null_mut(),
                )
            }
        } else {
            status
        };
        let banner = std::mem::take(&mut *lock(&OUTPUT));
        if status != 0 {
            return Err(SimulationError::SharedLibrary(format!(
                "ngSpice_Init returned {status}\n{banner}"
            )));
        }
        Ok(())
    }

    /// Runs a front-end command and returns the status (0 on success).
    fn command(&self, line: &str) -> Result<c_int, SimulationError> {
        let line = CString::new(line).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a command of ngspice contains a NUL character",
            )
        })?;
        // ngspice may modify the line in place.
        let mut bytes = line.into_bytes_with_nul();
        // SAFETY: a NUL-terminated buffer that outlives the call; the library is loaded.
        Ok(unsafe { (self.command)(bytes.as_mut_ptr().cast()) })
    }
}

/// The function `name` of `library`.
///
/// # Safety
/// `T` is the type of the function, and is used while the library is loaded.
#[cfg(not(target_os = "emscripten"))]
unsafe fn symbol<T: Copy>(library: &Library, name: &str) -> Result<T, SimulationError> {
    // SAFETY: as the caller ensures.
    unsafe { library.get::<T>(name.as_bytes()) }
        .map(|symbol| *symbol)
        .map_err(|e| SimulationError::SharedLibrary(format!("cannot find {name}: {e}")))
}

/// Collects a line of output, with the `stdout ` / `stderr ` prefix of the library removed.
unsafe extern "C" fn send_char(text: *mut c_char, _id: c_int, _user: *mut c_void) -> c_int {
    if text.is_null() {
        return 0;
    }
    // SAFETY: ngspice passes a NUL-terminated string valid during the call.
    let text = unsafe { c_string(text) };
    let line = ["stdout", "stderr"]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .map_or(&*text, |rest| rest.strip_prefix(' ').unwrap_or(rest));
    let mut output = lock(&OUTPUT);
    output.push_str(line);
    output.push('\n');
    0
}

/// Progress messages (`tran 45%`) are not needed.
unsafe extern "C" fn send_stat(_text: *mut c_char, _id: c_int, _user: *mut c_void) -> c_int {
    0
}

/// ngspice wants to exit (`quit`, or an error it cannot recover from).
unsafe extern "C" fn controlled_exit(
    _status: c_int,
    _unload: bool,
    _quit: bool,
    _id: c_int,
    _user: *mut c_void,
) -> c_int {
    EXITED.store(true, Ordering::SeqCst);
    0
}

/// A plot starts, before the operating point of its analysis; its vectors are taken from its first
/// point.
unsafe extern "C" fn send_init_data(
    info: *mut VecInfoAll,
    _id: c_int,
    _user: *mut c_void,
) -> c_int {
    if info.is_null() {
        return 0;
    }
    // SAFETY: ngspice passes a valid structure during the call.
    let plot_type = unsafe { c_string((*info).type_) };
    Active::with(|active, session| {
        session.prepare_plot(&plot_type);
        active.pending_plot = Some(plot_type);
    });
    0
}

/// An accepted point of the current plot.
unsafe extern "C" fn send_data(
    values: *mut VecValuesAll,
    _count: c_int,
    _id: c_int,
    _user: *mut c_void,
) -> c_int {
    if values.is_null() {
        return 0;
    }
    // SAFETY: ngspice passes `veccount` valid vector values during the call.
    let vectors: &[*mut VecValues] = unsafe {
        let all = &*values;
        if all.vecsa.is_null() {
            return 0;
        }
        std::slice::from_raw_parts(all.vecsa, all.veccount.max(0) as usize)
    };
    Active::with(|active, session| {
        if let Some(plot_type) = active.pending_plot.take() {
            // SAFETY: as above.
            let names: Vec<String> = vectors
                .iter()
                .map(|&v| unsafe { c_string((*v).name) })
                .collect();
            session.begin_plot(&plot_type, &names);
        }
        active.values.clear();
        // SAFETY: as above.
        active
            .values
            .extend(vectors.iter().map(|&v| unsafe { (*v).creal }));
        let set_breakpoint = active.set_breakpoint;
        session.accepted(&active.values, &mut |time| {
            // SAFETY: the library is loaded during the run.
            unsafe { set_breakpoint(time) };
        });
    });
    0
}

/// The value of an `EXTERNAL` voltage source, which ngspice adds to its DC value; 0 without a
/// session.
unsafe extern "C" fn get_vsrc_data(
    voltage: *mut f64,
    time: f64,
    name: *mut c_char,
    _id: c_int,
    _user: *mut c_void,
) -> c_int {
    if voltage.is_null() {
        return 0;
    }
    // SAFETY: ngspice passes a NUL-terminated name valid during the call.
    let name = unsafe { c_string(name) };
    let value = Active::with(|_, session| session.source(&name, time)).unwrap_or(0.0);
    // SAFETY: ngspice passes a pointer to the value to set.
    unsafe { *voltage = value };
    0
}

/// A string from ngspice (empty for null).
///
/// # Safety
/// `text` is null or a NUL-terminated string valid during the call.
unsafe fn c_string(text: *const c_char) -> String {
    if text.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}

/// Runs are not started in the background thread (`bg_run`), so its state is not needed.
unsafe extern "C" fn bg_thread_running(_running: bool, _id: c_int, _user: *mut c_void) -> c_int {
    0
}

#[cfg(all(test, not(any(windows, target_os = "emscripten"))))]
mod tests {
    use super::*;
    use crate::spice::temp_dir::TempDir;

    #[test]
    fn test_user_spiceinit() {
        let (cwd, home) = (TempDir::new("cwd").unwrap(), TempDir::new("home").unwrap());
        let find = || user_spiceinit(Some(cwd.path()), Some(home.path()));
        assert_eq!(find(), None);
        fs::write(home.join(".spiceinit"), "").unwrap();
        assert_eq!(find(), Some(home.join(".spiceinit")));
        fs::write(cwd.join(".spiceinit"), "").unwrap();
        assert_eq!(find(), Some(cwd.join(".spiceinit")));
        assert_eq!(user_spiceinit(None, None), None);
    }
}
