// Tests the page's side (CosimClient) reading the shared memory, with a fake worker in place of
// worker.js: the test writes the readings as the worker does (`exchange` in worker.js). No module
// is needed: `cargo xtask wasm` runs this file with panel.test.mjs, and `node --test` runs it alone.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { CosimClient } from '../../js/client.js';
import { COUNT_MASK, HEAD, assignControls, views } from '../../js/layout.js';

const capacity = { controls: 1, reads: 1, slots: 4 };

/**
 * Starts a client with a fake worker. `write(k)` writes reading k (time k, read `out` 10 k) as the
 * worker does: into slot k % slots, then HEAD = k + 1; `begin(k)` writes its time only, as the
 * worker does first. `frame()` resolves at the next onFrame.
 */
function fake({ onSample, onFrame, onEnd } = {}) {
  const seen = { samples: [], frames: [], prints: [], started: [] };
  let handler;
  let shared;
  let waiting = [];
  const client = new CosimClient({
    capacity,
    createWorker: () => ({
      on: (event, listener) => event === 'message' && (handler = listener),
      postMessage: (message) => {
        seen.started.push(message);
        shared = views(message.sab, message.capacity);
      },
      terminate: () => {},
    }),
    onSample: (time, reads) => {
      seen.samples.push({ time, out: reads.out });
      onSample?.(time, api);
    },
    onPrint: (text, error) => seen.prints.push({ text, error }),
    onEnd: (end) => onEnd?.(end, api),
    onFrame: (frame) => {
      seen.frames.push(frame);
      onFrame?.(frame, api);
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
    end() {
      handler({ type: 'end', status: 0, stderr: [] });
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

test('a start while the readings are passed begins a new run', async (t) => {
  for (const callback of ['onSample', 'onFrame']) {
    let restarted = false;
    const run = fake({
      [callback]: (_, api) => {
        if (restarted) return;
        restarted = true;
        api.client.start();
        // Readings of the new run, with those of the old one still to be passed.
        for (let k = 0; k < 2; k++) api.write(k);
        api.layout();
      },
    });
    t.after(() => run.client.stop());
    for (let k = 0; k < 3; k++) run.write(k);
    run.layout();
    while (run.seen.frames.at(-1)?.time !== 1) await run.frame();
    const old = callback === 'onSample' ? [0] : [0, 1, 2];
    assert.deepEqual(run.seen.samples.map(({ time }) => time), [...old, 0, 1], callback);
    assert.equal(run.seen.frames.at(-1).dropped, 0);
  }
});

test('a start while the last readings are passed is not stopped by the end', (t) => {
  let ended = 0;
  const run = fake({
    onSample: (_, { client }) => run.seen.started.length === 1 && client.start(),
    onEnd: () => ended++,
  });
  t.after(() => run.client.stop());
  run.write(0);
  run.layout();
  run.end();
  assert.equal(run.client.running, true);
  assert.equal(run.seen.started.length, 2);
  // The run that ended is not the one going on.
  assert.equal(ended, 0);
});

test('a stop while the readings are passed ends them', async () => {
  const run = fake({ onSample: (_, { client }) => client.stop() });
  for (let k = 0; k < 3; k++) run.write(k);
  run.layout();
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.deepEqual(run.seen.samples.map(({ time }) => time), [0]);
});

test('a value that is not a finite number is refused at the start', () => {
  const run = fake();
  for (const value of [NaN, Infinity, '5', undefined]) {
    assert.throws(() => run.client.start({ values: { vin: value } }), RangeError);
  }
  // The run going on is not stopped by it.
  assert.equal(run.client.running, true);
  run.client.stop();
});

test('values are assigned by name, whatever their case, and unknown names are reported', () => {
  const assigned = [];
  const reported = [];
  assignControls(
    ['Vin', 'load'],
    [['VIN', 1], ['nosuch', 2], ['vin', 3]],
    (index, value) => assigned.push([index, value]),
    (text) => reported.push(text),
  );
  assert.deepEqual(assigned, [[0, 1], [0, 3]]);
  assert.deepEqual(reported, ['no control named nosuch (controls: Vin, load)']);
});

test('values set before the start yield to those of the start', (t) => {
  const run = fake();
  t.after(() => run.client.stop());
  run.client.stop();
  run.client.set('VIN', 1);
  run.client.set('other', 2);
  run.client.start({ values: { vin: 3 } });
  assert.deepEqual(run.seen.started.at(-1).values, [['VIN', 1], ['other', 2], ['vin', 3]]);
});

test('a single slot is refused', () => {
  const createWorker = () => assert.fail('no worker is made');
  assert.throws(() => new CosimClient({ createWorker, capacity: { slots: 1 } }), RangeError);
  new CosimClient({ createWorker, capacity: { slots: 2 } });
});
