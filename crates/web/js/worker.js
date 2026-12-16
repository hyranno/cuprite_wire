// The Web Worker running the module (or a worker thread of Node, for tests):
//
//   import createModule from './circuit.js'; // built with the link arguments of this crate
//   import { serve } from './worker.js';
//   serve(createModule);
//
// It waits for the page (CosimClient of client.js) to start the run, runs the program's `main`
// with the panel given the shared memory, and tells the page:
//
//   { type: 'layout', controls, reads, interval }  the names, when the analysis starts
//   { type: 'print', text, error }                 a line of the program's stdout (stderr if error)
//   { type: 'end', status, error, stderr }         the end of the program: its exit status, the
//                                                  JavaScript error that stopped it, if any, and
//                                                  the last lines of its stderr

import { COUNT_MASK, HEAD, LAG, SHIFTED, SPEED, VERSION, WAKE, assignControls, views } from './layout.js';

/** The last lines of stderr kept for the end message. */
const STDERR_LINES = 50;

async function port() {
  if (typeof WorkerGlobalScope !== 'undefined') {
    return {
      post: (message) => self.postMessage(message),
      listen: (handler) => self.addEventListener('message', (event) => handler(event.data)),
    };
  }
  const { parentPort } = await import('node:worker_threads');
  return {
    post: (message) => parentPort.postMessage(message),
    listen: (handler) => parentPort.on('message', handler),
  };
}

/** Runs the module `createModule` (the default export of the module built by Emscripten) when the page starts it. */
export async function serve(createModule) {
  const { post, listen } = await port();
  let started = false;
  listen((message) => {
    if (message?.type !== 'start' || started) return;
    // One run per worker: ngspice keeps state from run to run, and the page makes a new worker.
    started = true;
    run(createModule, message, post);
  });
}

async function run(createModule, { sab, capacity, args, values }, post) {
  const shared = views(sab, capacity);
  let written = 0;
  const stderr = [];
  const cuprite = {
    version: VERSION,
    begin(controls, reads, interval, initial) {
      if (controls.length > capacity.controls || reads.length > capacity.reads) {
        throw new Error(
          `the panel has ${controls.length} controls and ${reads.length} readings, ` +
            `more than the capacity ${JSON.stringify(capacity)}`,
        );
      }
      assignControls(
        controls,
        values,
        (index, value) => {
          initial[index] = value;
        },
        (text) => post({ type: 'print', text, error: true }),
      );
      shared.controls.set(initial);
      post({ type: 'layout', controls, reads, interval });
    },
    speed: () => shared.numbers[SPEED],
    now: () => performance.now() / 1000,
    wait(seconds) {
      Atomics.wait(shared.ints, WAKE, 0, seconds * 1000);
    },
    exchange(time, reads, lag, shifted, controls) {
      const at = (written % shared.slots) * shared.stride;
      shared.ring[at] = time;
      shared.ring.set(reads, at + 1);
      shared.numbers[LAG] = lag;
      shared.numbers[SHIFTED] = shifted;
      written += 1;
      Atomics.store(shared.ints, HEAD, written & COUNT_MASK);
      controls.set(shared.controls.subarray(0, controls.length));
    },
  };
  let status;
  let error;
  try {
    await createModule({
      arguments: args,
      cuprite,
      print: (text) => post({ type: 'print', text, error: false }),
      printErr: (text) => {
        stderr.push(text);
        if (stderr.length > STDERR_LINES) stderr.shift();
        post({ type: 'print', text, error: true });
      },
      onExit: (code) => {
        status = code;
      },
    });
  } catch (thrown) {
    if (thrown?.name === 'ExitStatus') status = thrown.status;
    else error = String(thrown?.stack ?? thrown);
  }
  post({ type: 'end', status, error, stderr });
}
