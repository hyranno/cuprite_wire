// The memory shared by the page (client.js) and the worker (worker.js): a SharedArrayBuffer of
//
//   Int32  [HEAD]     readings written so far, modulo 2^31 (COUNT_MASK + 1)
//          [WAKE]     waited on by the worker, notified by the page when it changes the speed
//   Float64 at 16:
//          [SPEED]    simulated time over wall time, 0 to pause, Infinity for as fast as possible
//          [LAG]      how late the last reading was, in seconds
//          [SHIFTED]  how far the pace has moved because readings were too late, in seconds
//          controls   the values of the controls, in the order of the layout
//          ring       `slots` readings of [time, reads...] (`1 + capacity.reads` numbers each)
//
// `capacity` gives the room: { controls, reads, slots }.

/**
 * The version of cuprite_wire_web this JavaScript belongs to. The module checks it against its
 * own when the run starts (library.js); a test checks it against the version of the crate.
 */
export const VERSION = '0.12.0';

export const HEAD = 0;
export const WAKE = 1;
export const SPEED = 0;
export const LAG = 1;
export const SHIFTED = 2;

/** The readings are counted modulo 2^31: `count & COUNT_MASK`. */
export const COUNT_MASK = 0x7fffffff;

const INTS = 4;
const NUMBERS = 3;

export const DEFAULT_CAPACITY = Object.freeze({ controls: 64, reads: 64, slots: 1024 });

/**
 * Assigns `values`, the pairs of a name and a value in order, to the controls `names` (their case
 * does not matter): `assign(index, value)`. `report(text)` tells of a name that is not a control.
 */
export function assignControls(names, values, assign, report) {
  const lower = names.map((name) => name.toLowerCase());
  for (const [name, value] of values) {
    const index = lower.indexOf(name.toLowerCase());
    if (index < 0) report(`no control named ${name} (controls: ${names.join(', ')})`);
    else assign(index, value);
  }
}

/** The size of the memory for `capacity`, in bytes. */
export function byteLength(capacity) {
  return INTS * 4 + 8 * (NUMBERS + capacity.controls + capacity.slots * (1 + capacity.reads));
}

/** The views of the memory. */
export function views(sab, capacity) {
  const numbers = new Float64Array(sab, INTS * 4);
  const stride = 1 + capacity.reads;
  return {
    ints: new Int32Array(sab, 0, INTS),
    numbers,
    controls: numbers.subarray(NUMBERS, NUMBERS + capacity.controls),
    ring: numbers.subarray(NUMBERS + capacity.controls),
    stride,
    slots: capacity.slots,
  };
}
