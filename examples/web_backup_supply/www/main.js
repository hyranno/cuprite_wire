// The page: starts the simulation in a worker (worker.js) with CosimClient, passes the values of
// the inputs to the controls of the panel, and draws the readings of the last seconds.

import { CosimClient, ensureCrossOriginIsolated } from './cuprite/client.js';

const $ = (id) => document.getElementById(id);
const status = (text) => ($('status').textContent = text);
const log = (text) => ($('log').textContent += text + '\n');

/** The controls of the panel (src/main.rs): their inputs and how to show their values. */
const CONTROLS = {
  supply_v: (v) => `${v.toFixed(1)} V`,
  supply_r: (v) => `${v.toFixed(2)} Ω`,
  battery_r: (v) => `${v.toFixed(2)} Ω`,
  load: (v) => `${(v * 1000).toFixed(0)} mA`,
};

/** The voltages drawn: pin of the panel, label, color. */
const TRACES = [
  ['supply', 'supply', '#1f77b4'],
  ['vin', 'diode OR', '#ff7f0e'],
  ['battery', 'battery', '#2ca02c'],
  ['vout', 'output', '#d62728'],
];
/** The seconds of simulated time drawn, and the highest voltage. */
const SPAN = 2;
const TOP = 16;

/** The values of all the controls, from the inputs. */
function values() {
  const values = { jumper: $('jumper').checked ? 1 : 0 };
  for (const [name, format] of Object.entries(CONTROLS)) {
    values[name] = +$(name).value;
    $(name).nextElementSibling.textContent = format(values[name]);
  }
  return values;
}

/** The readings drawn: [time, voltages of TRACES...]. */
const history = [];

function draw() {
  const canvas = $('plot');
  const g = canvas.getContext('2d');
  g.clearRect(0, 0, canvas.width, canvas.height);
  if (history.length < 2) return;
  const end = history[history.length - 1][0];
  const x = (t) => ((t - (end - SPAN)) / SPAN) * canvas.width;
  const y = (v) => canvas.height * (1 - v / TOP);
  g.strokeStyle = '#eee';
  for (let v = 0; v <= TOP; v += 2) {
    g.beginPath();
    g.moveTo(0, y(v));
    g.lineTo(canvas.width, y(v));
    g.stroke();
  }
  TRACES.forEach(([, , color], k) => {
    g.strokeStyle = color;
    g.lineWidth = 2;
    g.beginPath();
    history.forEach((row, i) => (i ? g.lineTo(x(row[0]), y(row[k + 1])) : g.moveTo(x(row[0]), y(row[k + 1]))));
    g.stroke();
  });
}

$('legend').innerHTML =
  TRACES.map(([, label, color]) => `<span><span class="swatch" style="background:${color}"></span>${label}</span>`).join('') +
  `<span>(the last ${SPAN} s, 0 to ${TOP} V)</span>`;
values();

if (!(await ensureCrossOriginIsolated('./coi-sw.js'))) {
  status('This page needs cross-origin isolation, set up by a Service Worker: serve it over HTTPS or from localhost.');
} else {
  const client = new CosimClient({
    createWorker: () => new Worker('./worker.js', { type: 'module' }),
    onSample: (time, reads) => {
      history.push([time, ...TRACES.map(([pin]) => reads[pin])]);
    },
    onFrame: ({ time, lag, shifted, dropped }) => {
      while (history.length && history[0][0] < time - SPAN) history.shift();
      const reads = client.latest?.reads;
      if (!reads) return;
      $('readings').textContent =
        `time ${time.toFixed(3)} s   late ${(lag * 1000).toFixed(0)} ms   moved on ${shifted.toFixed(2)} s   readings lost ${dropped}\n` +
        TRACES.map(([pin, label]) => `${label} ${reads[pin].toFixed(3)} V`).join('   ') +
        `   battery charge ${(reads.soc * 100).toFixed(2)} %`;
      draw();
    },
    onPrint: (text, error) => log(error ? `stderr: ${text}` : text),
    onEnd: ({ status: code, error, stderr }) => {
      status(`The run ended (exit status ${code}${error ? `, ${error}` : ''}). Start runs it again.`);
      if (stderr.length) log(stderr.join('\n'));
      $('start').disabled = false;
      $('stop').disabled = true;
    },
  });

  const speed = () => Number($('speed').value);
  for (const name of [...Object.keys(CONTROLS), 'jumper']) {
    $(name).addEventListener('input', () => {
      const all = values();
      client.set(name, all[name]);
    });
  }
  $('speed').addEventListener('change', () => client.setSpeed(speed()));
  $('start').addEventListener('click', () => {
    history.length = 0;
    $('log').textContent = '';
    client.start({ values: values(), speed: speed() });
    status('Running.');
    $('start').disabled = true;
    $('stop').disabled = false;
  });
  $('stop').addEventListener('click', () => {
    client.stop();
    status('Stopped. Start runs it again from the beginning.');
    $('start').disabled = false;
    $('stop').disabled = true;
  });
  status('Ready: press Start.');
  $('start').disabled = false;
}
