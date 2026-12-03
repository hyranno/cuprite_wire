// Checks the page of the example put together by `cargo xtask wasm` (CUPRITE_WEB_EXAMPLE_SITE):
// the files its scripts import are there, and the module runs the circuit in a worker thread of
// Node with the page's side (CosimClient), as the page does.

import assert from 'node:assert/strict';
import { copyFileSync, existsSync, mkdtempSync, readFileSync, readdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { Worker } from 'node:worker_threads';

const site = process.env.CUPRITE_WEB_EXAMPLE_SITE;
assert.ok(site, 'set CUPRITE_WEB_EXAMPLE_SITE to the page put together by cargo xtask wasm');
const { CosimClient } = await import(pathToFileURL(join(site, 'cuprite/client.js')).href);

test('the scripts of the page find what they import', () => {
  const scripts = ['main.js', 'worker.js', ...readdirSync(join(site, 'cuprite')).map((name) => `cuprite/${name}`)];
  const html = readFileSync(join(site, 'index.html'), 'utf8');
  assert.match(html, /<script type="module" src="main.js">/);
  for (const script of scripts) {
    // Without the comments, which name files of other programs.
    const source = readFileSync(join(site, script), 'utf8').replace(/^\s*\/\/.*$/gm, '');
    const urls = [
      ...[...source.matchAll(/^import .* from '(\.[^']+)'/gm)].map((match) => match[1]),
      ...[...source.matchAll(/'(\.\/[\w-]+\.js)'/g)].map((match) => match[1]),
    ];
    for (const url of urls) {
      assert.ok(existsSync(join(site, dirname(script), url)), `${script} refers to ${url}, which is not in the site`);
    }
  }
  assert.ok(existsSync(join(site, 'web_backup_supply.wasm')));
});

test('the module runs the circuit', async () => {
  // Node reads a `.js` file as CommonJS outside a package of ES modules: copy the module as `.mjs`.
  const dir = mkdtempSync(join(tmpdir(), 'cuprite-web-example-'));
  copyFileSync(join(site, 'web_backup_supply.js'), join(dir, 'web_backup_supply.mjs'));
  copyFileSync(join(site, 'web_backup_supply.wasm'), join(dir, 'web_backup_supply.wasm'));
  const module = pathToFileURL(join(dir, 'web_backup_supply.mjs')).href;
  const worker = new URL('../../../crates/web/tests/node/worker.mjs', import.meta.url);

  const samples = [];
  let layout;
  const end = await new Promise((resolve) => {
    const client = new CosimClient({
      createWorker: () => new Worker(worker, { workerData: { module } }),
      onLayout: (value) => (layout = value),
      onSample: (time, reads) => samples.push({ time, reads }),
      onEnd: resolve,
    });
    // The supply off from the start: the battery feeds the regulator.
    client.start({ args: ['0.3'], values: { supply_v: 0 }, speed: Infinity });
  });
  assert.equal(end.status, 0, end.stderr.join('\n'));
  assert.deepEqual(layout.controls, ['supply_v', 'supply_r', 'battery_r', 'jumper', 'load']);
  const last = samples.at(-1);
  assert.ok(Math.abs(last.time - 0.3) < 1e-6, `the last reading at ${last.time} s`);
  assert.ok(Math.abs(last.reads.vout - 3.3) < 0.05, `the output at ${last.reads.vout} V`);
  assert.ok(last.reads.supply < 0.1, `the supply at ${last.reads.supply} V`);
  assert.ok(last.reads.vin > 6.5, `the diode OR at ${last.reads.vin} V, from the battery`);
});
