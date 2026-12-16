// The page's side of a run: starts the worker (worker.js), sets the controls and reads the
// readings through the shared memory (layout.js).

import { COUNT_MASK, DEFAULT_CAPACITY, HEAD, LAG, SHIFTED, SPEED, WAKE, assignControls, byteLength, views } from './layout.js';

/** Polls the readings once a frame (or every 16 ms where there are no frames, as in Node). */
const nextFrame =
  typeof requestAnimationFrame === 'function'
    ? (callback) => requestAnimationFrame(callback)
    : (callback) => setTimeout(callback, 16);

/** Listens to a Web Worker or a worker thread of Node. */
function listen(worker, onMessage, onError) {
  if (typeof worker.addEventListener === 'function') {
    worker.addEventListener('message', (event) => onMessage(event.data));
    worker.addEventListener('error', (event) => onError(event.message ?? String(event)));
  } else {
    worker.on('message', onMessage);
    worker.on('error', (error) => onError(String(error?.stack ?? error)));
  }
}

/**
 * Runs the module of a circuit with a WebPanel in a worker, and connects it to the page.
 *
 * Options:
 * - `createWorker()`: makes the worker that serves the module (worker.js), e.g.
 *   `() => new Worker('./worker.js', { type: 'module' })`.
 * - `capacity`: the room in the shared memory: `{ controls, reads, slots }` (DEFAULT_CAPACITY);
 *   `slots` readings are kept until the page polls them, once a frame. `slots` must be 2 or more:
 *   the page cannot tell the last reading in a single slot from one the worker is writing over.
 * - `onLayout({ controls, reads, interval })`: the names of the panel, when the analysis starts.
 * - `onSample(time, reads)`: each reading, in order: the simulated time and the voltages by pin name.
 * - `onFrame({ time, lag, shifted, dropped })`: once a frame with new readings: the time of the last
 *   one passed to `onSample`, how late the last reading was and how far the pace has moved on
 *   (seconds), and the readings lost so far because the page polled too late.
 *   A `start()` or `stop()` in `onSample` or `onFrame` leaves out the rest of the readings.
 * - `onPrint(text, error)`: a line of the program's stdout (stderr if `error`), and the names of values
 *   that are not a control of the panel (with `error`).
 * - `onEnd({ status, error, stderr })`: the program ended (not after `stop()`): its exit status
 *   (non-zero after an error or a panic), the JavaScript error that stopped it, and the last lines
 *   of its stderr. `start()` runs it again in a new worker.
 */
export class CosimClient {
  #options;
  #capacity;
  #worker = null;
  #shared = null;
  #layout = null;
  /** Values set before the layout is known, or since the last frame. */
  #pending = new Map();
  #read = 0;
  #dropped = 0;
  #running = false;
  #latest = null;

  constructor(options) {
    if (typeof options?.createWorker !== 'function') throw new TypeError('createWorker is required');
    this.#options = options;
    this.#capacity = { ...DEFAULT_CAPACITY, ...options.capacity };
    if (!Number.isInteger(this.#capacity.slots) || this.#capacity.slots < 2) {
      throw new RangeError(`capacity.slots must be an integer, 2 or more: ${this.#capacity.slots}`);
    }
  }

  /** Whether a run is going on. */
  get running() {
    return this.#running;
  }

  /** The names of the panel of the run ({ controls, reads, interval }), once it has started. */
  get layout() {
    return this.#layout;
  }

  /** The last reading: { time, reads, lag, shifted }, or null. */
  get latest() {
    return this.#latest;
  }

  /**
   * Starts a run in a new worker (stopping the one going on): `args` are the program's arguments,
   * `values` the values of controls by name (case-insensitive) to start with (the others start at
   * their initial value in Rust), and `speed` simulated time over wall time (0 pauses, Infinity runs as fast as
   * it can).
   */
  start({ args = [], values = {}, speed = 1 } = {}) {
    Object.entries(values).forEach(([name, value]) => checkValue(name, value));
    checkSpeed(speed);
    this.stop();
    const sab = new SharedArrayBuffer(byteLength(this.#capacity));
    this.#shared = views(sab, this.#capacity);
    this.#layout = null;
    this.#latest = null;
    this.#read = 0;
    this.#dropped = 0;
    // In order: a later value of a control replaces an earlier one.
    const initial = [...this.#pending, ...Object.entries(values)];
    this.#pending.clear();
    this.#shared.numbers[SPEED] = speed;
    const worker = this.#options.createWorker();
    this.#worker = worker;
    this.#running = true;
    listen(
      worker,
      (message) => worker === this.#worker && this.#message(message),
      (error) => worker === this.#worker && this.#end({ status: undefined, error, stderr: [] }),
    );
    worker.postMessage({ type: 'start', sab, capacity: this.#capacity, args, values: initial });
    const frame = () => {
      if (worker !== this.#worker) return;
      this.#poll();
      nextFrame(frame);
    };
    nextFrame(frame);
  }

  /** Stops the run (terminates the worker). */
  stop() {
    if (this.#worker) {
      this.#worker.terminate();
      this.#worker = null;
    }
    this.#running = false;
  }

  /**
   * Sets a control by name (case-insensitive). Values set within a frame are passed once, the
   * latest, at the next frame; the panel takes them at its next reading.
   */
  set(name, value) {
    checkValue(name, value);
    this.#pending.set(name, value);
  }

  /** Changes the speed: simulated time over wall time, 0 to pause, Infinity as fast as it can. */
  setSpeed(speed) {
    if (!this.#shared) return;
    this.#shared.numbers[SPEED] = checkSpeed(speed);
    Atomics.notify(this.#shared.ints, WAKE);
  }

  #message(message) {
    switch (message?.type) {
      case 'layout':
        this.#layout = { controls: message.controls, reads: message.reads, interval: message.interval };
        this.#options.onLayout?.(this.#layout);
        this.#flush();
        break;
      case 'print':
        this.#options.onPrint?.(message.text, message.error);
        break;
      case 'end':
        this.#end(message);
        break;
    }
  }

  #end(message) {
    const worker = this.#worker;
    this.#poll();
    // A callback stopped the run, or started another one.
    if (worker !== this.#worker) return;
    this.stop();
    this.#options.onEnd?.({ status: message.status, error: message.error, stderr: message.stderr ?? [] });
  }

  /** Writes the pending values of the controls the panel has. */
  #flush() {
    if (!this.#layout) return;
    // Taken before `onPrint` is called, which may start another run.
    const { controls } = this.#shared;
    const values = [...this.#pending];
    this.#pending.clear();
    assignControls(
      this.#layout.controls,
      values,
      (index, value) => {
        controls[index] = value;
      },
      (text) => this.#options.onPrint?.(text, true),
    );
  }

  /** Passes the readings written since the last poll. */
  #poll() {
    const worker = this.#worker;
    if (!worker) return;
    this.#flush();
    if (worker !== this.#worker) return;
    const shared = this.#shared;
    const head = Atomics.load(shared.ints, HEAD);
    let count = (head - (this.#read & COUNT_MASK)) & COUNT_MASK;
    if (count === 0 || !this.#layout) return;
    if (count > shared.slots) {
      this.#dropped += count - shared.slots;
      this.#read += count - shared.slots;
      count = shared.slots;
    }
    const names = this.#layout.reads;
    let last;
    for (let n = 0; n < count; n++) {
      const at = ((this.#read + n) % shared.slots) * shared.stride;
      const time = shared.ring[at];
      const reads = {};
      names.forEach((name, index) => {
        reads[name] = shared.ring[at + 1 + index];
      });
      // The worker writes reading k into slot k % slots and then sets HEAD to k + 1: while it writes
      // over this reading (read + n), with reading read + n + slots, HEAD is that number already.
      // Right after the readings were cut to `slots` above, this drops the first one even if the
      // worker is not writing over it: the page cannot tell, so it drops it to be safe.
      const now = Atomics.load(shared.ints, HEAD);
      if (((now - (this.#read & COUNT_MASK)) & COUNT_MASK) >= shared.slots + n) {
        this.#dropped += 1;
        continue;
      }
      last = time;
      this.#latest = { time, reads, lag: shared.numbers[LAG], shifted: shared.numbers[SHIFTED] };
      this.#options.onSample?.(time, reads);
      // The callback stopped the run, or started another one, whose readings are counted from 0.
      if (worker !== this.#worker) return;
    }
    this.#read += count;
    // Without a reading passed, the readings dropped are told at the next frame with one.
    if (last === undefined) return;
    this.#options.onFrame?.({
      time: last,
      lag: shared.numbers[LAG],
      shifted: shared.numbers[SHIFTED],
      dropped: this.#dropped,
    });
  }
}

function checkSpeed(speed) {
  if (typeof speed !== 'number' || !(speed >= 0)) {
    throw new RangeError(`the speed must be a number, 0 or more: ${speed}`);
  }
  return speed;
}

function checkValue(name, value) {
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    throw new RangeError(`the value of ${name} must be a finite number: ${value}`);
  }
}

/**
 * Makes the page cross-origin isolated, which the shared memory needs: on a host that cannot set
 * the headers (e.g. GitHub Pages), registers the Service Worker `serviceWorkerUrl` (coi-sw.js)
 * adding them and reloads the page once. Resolves to true if the page is isolated, false if it
 * cannot be (no Service Worker: the page must be served over HTTPS or from localhost); it does not
 * resolve while the page reloads.
 */
export async function ensureCrossOriginIsolated(serviceWorkerUrl) {
  const key = 'cuprite-coi-reloaded';
  if (globalThis.crossOriginIsolated) {
    sessionStorage.removeItem(key);
    return true;
  }
  if (!('serviceWorker' in navigator)) return false;
  await navigator.serviceWorker.register(serviceWorkerUrl);
  if (sessionStorage.getItem(key)) {
    // Reloaded once already: the Service Worker does not make the page isolated.
    sessionStorage.removeItem(key);
    return false;
  }
  sessionStorage.setItem(key, '1');
  await navigator.serviceWorker.ready;
  location.reload();
  return new Promise(() => {});
}
