// Runs the example panel_check, built for wasm32-unknown-emscripten, in a worker thread of Node
// with the page's side (CosimClient). `cargo xtask wasm` builds it and runs this file with
// CUPRITE_WEB_CHECK_MODULE set to the module (panel_check.js, next to panel_check.wasm).

import assert from 'node:assert/strict';
import { copyFileSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { Worker } from 'node:worker_threads';
import { CosimClient } from '../../js/client.js';

// Node reads a `.js` file as CommonJS outside a package of ES modules: copy the module as `.mjs`
// next to its `.wasm`, which it loads relative to itself.
const built = process.env.CUPRITE_WEB_CHECK_MODULE;
assert.ok(built, 'set CUPRITE_WEB_CHECK_MODULE to the built panel_check.js');
const dir = mkdtempSync(join(tmpdir(), 'cuprite-web-'));
const name = basename(built, '.js');
copyFileSync(built, join(dir, `${name}.mjs`));
copyFileSync(join(dirname(built), `${name}.wasm`), join(dir, `${name}.wasm`));
const module = pathToFileURL(join(dir, `${name}.mjs`)).href;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Waits until the run has read at `time` seconds of simulated time, rather than for a wall time:
 * the module may take long to start (a cold CI runner).
 */
async function reached(client, time) {
  while (!(client.latest?.time >= time)) await sleep(5);
}

/** Starts a run; resolves at its end with what the page saw. `during(client, seen)` runs meanwhile. */
function run(start, during = async () => {}) {
  return new Promise((resolve, reject) => {
    const seen = { samples: [], layouts: [], frames: [], prints: [] };
    const began = performance.now();
    const client = new CosimClient({
      createWorker: () => new Worker(new URL('./worker.mjs', import.meta.url), { workerData: { module } }),
      onLayout: (layout) => seen.layouts.push(layout),
      onSample: (time, reads) => seen.samples.push({ time, reads, wall: (performance.now() - began) / 1000 }),
      onFrame: (frame) => seen.frames.push(frame),
      onPrint: (text, error) => seen.prints.push({ text, error }),
      onEnd: (end) => resolve({ ...seen, end, client, wall: (performance.now() - began) / 1000 }),
    });
    client.start(start);
    during(client, seen).catch(reject);
  });
}

const near = (actual, expected, tolerance, what) =>
  assert.ok(Math.abs(actual - expected) <= tolerance, `${what}: ${actual}, expected ${expected}`);

test('readings at every interval, with the values set before the run', async () => {
  const seen = await run({ args: ['run', '0.05'], values: { vin: 1.5 }, speed: Infinity });
  assert.deepEqual(seen.end, { status: 0, error: undefined, stderr: [] });
  assert.deepEqual(seen.layouts, [{ controls: ['vin'], reads: ['vin', 'out'], interval: 1e-3 }]);
  assert.equal(seen.samples.length, 51);
  seen.samples.forEach(({ time }, k) => near(time, k * 1e-3, 1e-9, `time ${k}`));
  near(seen.samples[0].reads.vin, 1.0, 1e-6, 'the initial value at the operating point');
  near(seen.samples[1].reads.vin, 1.5, 1e-6, 'the value set before the run');
  near(seen.samples[50].reads.out, 1.5, 1e-3, 'the RC settled');
  assert.ok(seen.prints.some(({ text }) => text === 'done'));
  assert.equal(seen.frames.at(-1).dropped, 0);
});

test('the names of the values set before the run', async () => {
  const seen = await run({ args: ['run', '0.003'], values: { VIN: 1.5, nosuch: 1 }, speed: Infinity });
  assert.equal(seen.end.status, 0);
  near(seen.samples.at(-1).reads.vin, 1.5, 1e-6, 'the value set in another case');
  assert.deepEqual(
    seen.prints.filter(({ error }) => error),
    [{ text: 'no control named nosuch (controls: vin)', error: true }],
  );
});

test('a run at real time, with a value changed while it runs', async () => {
  const seen = await run({ args: ['run', '0.4'], speed: 1 }, async (client) => {
    await reached(client, 0.1);
    client.set('VIN', 2);
  });
  assert.equal(seen.end.status, 0);
  assert.equal(seen.samples.length, 401);
  assert.ok(seen.wall >= 0.38, `ran for ${seen.wall} s`);
  // Each reading came at its time (not before; the first one starts the pace).
  const start = seen.samples[0].wall - seen.samples[0].time;
  for (const { time, wall } of seen.samples) assert.ok(wall >= start + time - 0.02, `${time} at ${wall}`);
  const changed = seen.samples.findIndex(({ reads }) => reads.vin > 1.5);
  // Set at 0.1 s or a frame later: taken at the next reading.
  assert.ok(changed > 100 && changed < 200, `changed at ${changed}`);
  near(seen.samples.at(-1).reads.vin, 2, 1e-6, 'the value set');
  near(seen.samples.at(-1).reads.out, 2, 0.01, 'the RC following it');
});

test('a pause holds the run, and an infinite speed finishes it', async () => {
  let paused;
  const seen = await run({ args: ['run', '1'], speed: 1 }, async (client) => {
    await reached(client, 0.1);
    client.setSpeed(0);
    await sleep(100);
    paused = client.latest.time;
    await sleep(300);
    assert.equal(client.latest.time, paused, 'the time while paused');
    client.setSpeed(Infinity);
  });
  assert.equal(seen.end.status, 0);
  assert.equal(seen.samples.length, 1001);
  // The rest (about 0.9 s) in less than its time at real time.
  const resumed = seen.samples.find(({ time }) => time > paused + 1e-9);
  const rest = seen.samples.at(-1).wall - resumed.wall;
  assert.ok(rest < 0.6, `the rest ran for ${rest} s`);
});

test('a panic of a model ends the program with its message', async () => {
  // At speed 1: the panic unwinds through a run waiting with Atomics.wait.
  const seen = await run({ args: ['panic', '0.01'], speed: 1 });
  assert.equal(seen.end.status, 101);
  assert.equal(seen.end.error, undefined);
  assert.ok(seen.end.stderr.some((line) => line.includes('the model panicked at')), seen.end.stderr.join('\n'));
});

// The time points ngspice takes as one are those of the library with XSPICE
// (tools/build_ngspice_wasm.sh): by default they were up to 0.5 ns apart here.
test('two time points close to each other are both reached', async () => {
  const seen = await run({ args: ['close', '0.003'], speed: Infinity });
  assert.equal(seen.end.status, 0);
  assert.ok(
    seen.prints.some(({ text }) => text === 'reached [true, true]'),
    JSON.stringify(seen.prints),
  );
});

test('an error of ngspice ends the program with a failure', async () => {
  const seen = await run({ args: ['error', '0.01'], speed: Infinity });
  assert.equal(seen.end.status, 1);
  assert.ok(seen.end.stderr.length > 0);
  assert.equal(seen.samples.length, 0);
});

test('JavaScript of another version ends the run with an error', async () => {
  const seen = await new Promise((resolve) => {
    const client = new CosimClient({
      createWorker: () =>
        new Worker(new URL('./worker.mjs', import.meta.url), { workerData: { module, version: '0.0.0' } }),
      onSample: () => assert.fail('a reading with JavaScript of another version'),
      onEnd: resolve,
    });
    client.start({ args: ['run', '0.01'], speed: Infinity });
  });
  assert.equal(seen.status, 101);
  const message = /built with cuprite_wire_web \d+\.\d+\.\d+\S*, but its JavaScript \(js\/\) is version 0\.0\.0/;
  assert.ok(seen.stderr.some((line) => message.test(line)), seen.stderr.join('\n'));
});

test('a panel larger than the shared memory ends the run with its message', async () => {
  const seen = await new Promise((resolve) => {
    const client = new CosimClient({
      createWorker: () => new Worker(new URL('./worker.mjs', import.meta.url), { workerData: { module } }),
      capacity: { reads: 1 },
      onSample: () => assert.fail('a reading beyond the capacity'),
      onEnd: resolve,
    });
    client.start({ args: ['run', '0.01'], speed: Infinity });
  });
  assert.equal(seen.status, 101);
  assert.ok(seen.stderr.some((line) => line.includes('more than the capacity')), seen.stderr.join('\n'));
});

test('stop ends the run without onEnd, and start runs again', async () => {
  let ended = false;
  const client = new CosimClient({
    createWorker: () => new Worker(new URL('./worker.mjs', import.meta.url), { workerData: { module } }),
    onEnd: () => {
      ended = true;
    },
  });
  client.start({ args: ['run', '10'], speed: 1 });
  await reached(client, 0.1);
  client.stop();
  assert.equal(client.running, false);
  await sleep(100);
  assert.equal(ended, false);
  const again = await new Promise((resolve) => {
    const second = new CosimClient({
      createWorker: () => new Worker(new URL('./worker.mjs', import.meta.url), { workerData: { module } }),
      onEnd: resolve,
    });
    second.start({ args: ['run', '0.01'], speed: Infinity });
  });
  assert.equal(again.status, 0);
});
