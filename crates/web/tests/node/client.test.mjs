// Tests the page's side (CosimClient) reading the shared memory, with a fake worker in place of
// worker.js: the test writes the readings as the worker does (`exchange` in worker.js). No module
// is needed: `cargo xtask wasm` runs this file with panel.test.mjs, and `node --test` runs it alone.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { CosimClient } from '../../js/client.js';
import { COUNT_MASK, HEAD, views } from '../../js/layout.js';

const capacity = { controls: 1, reads: 1, slots: 4 };

/**
 * Starts a client with a fake worker. `write(k)` writes reading k (time k, read `out` 10 k) as the
 * worker does: into slot k % slots, then HEAD = k + 1; `begin(k)` writes its time only, as the
 * worker does first. `frame()` resolves at the next onFrame.
 */
function fake({ onSample } = {}) {
  const seen = { samples: [], frames: [] };
  let handler;
  let shared;
  let waiting = [];
  const client = new CosimClient({
    capacity,
    createWorker: () => ({
      on: (event, listener) => event === 'message' && (handler = listener),
      postMessage: (message) => {
        shared = views(message.sab, message.capacity);
      },
      terminate: () => {},
    }),
    onSample: (time, reads) => {
      seen.samples.push({ time, out: reads.out });
      onSample?.(time, api);
    },
    onFrame: (frame) => {
      seen.frames.push(frame);
      const resolve = waiting;
      waiting = [];
      resolve.forEach((f) => f(frame));
    },
  });
  const slot = (k) => (k % shared.slots) * shared.stride;
  const api = {
    client,
    seen,
    write(k) {
      shared.ring[slot(k)] = k;
      shared.ring[slot(k) + 1] = 10 * k;
      Atomics.store(shared.ints, HEAD, (k + 1) & COUNT_MASK);
    },
    begin(k) {
      shared.ring[slot(k)] = k;
    },
    layout() {
      handler({ type: 'layout', controls: ['vin'], reads: ['out'], interval: 1 });
    },
    frame: () => new Promise((resolve) => waiting.push(resolve)),
  };
  client.start();
  return api;
}

test('a reading the worker is writing over is dropped', async (t) => {
  const run = fake({
    // While the page passes reading 0, the worker writes readings 2 to 4 and starts reading 5,
    // over reading 1 (slot 1): HEAD is 5 already.
    onSample: (time, { write, begin }) => {
      if (time !== 0) return;
      for (let k = 2; k <= 4; k++) write(k);
      begin(5);
    },
  });
  t.after(() => run.client.stop());
  run.write(0);
  run.write(1);
  run.layout();
  assert.deepEqual(await run.frame(), { time: 0, lag: 0, shifted: 0, dropped: 1 });
  assert.deepEqual(await run.frame(), { time: 4, lag: 0, shifted: 0, dropped: 1 });
  run.write(5);
  assert.deepEqual(await run.frame(), { time: 5, lag: 0, shifted: 0, dropped: 1 });
  assert.deepEqual(
    run.seen.samples.map(({ time }) => time),
    [0, 2, 3, 4, 5],
  );
  run.seen.samples.forEach(({ time, out }) => assert.equal(out, 10 * time));
});

test('readings lost while the page polled too late are counted', async (t) => {
  const run = fake();
  t.after(() => run.client.stop());
  for (let k = 0; k < 10; k++) run.write(k);
  run.layout();
  // Slots 0 to 3 hold readings 8, 9, 6, 7. Reading 6, the first kept, may be being written over
  // (by reading 10, with HEAD 10): it is dropped too.
  assert.deepEqual(await run.frame(), { time: 9, lag: 0, shifted: 0, dropped: 7 });
  for (let k = 10; k < 13; k++) run.write(k);
  assert.deepEqual(await run.frame(), { time: 12, lag: 0, shifted: 0, dropped: 7 });
  const times = run.seen.samples.map(({ time }) => time);
  assert.deepEqual(times, [7, 8, 9, 10, 11, 12]);
  // Each reading is passed or counted as dropped.
  assert.equal(times.length + run.seen.frames.at(-1).dropped, 13);
  run.seen.samples.forEach(({ time, out }) => assert.equal(out, 10 * time));
});

test('a single slot is refused', () => {
  const createWorker = () => assert.fail('no worker is made');
  assert.throws(() => new CosimClient({ createWorker, capacity: { slots: 1 } }), RangeError);
  new CosimClient({ createWorker, capacity: { slots: 2 } });
});
