// The worker of the tests: serves the module named by the page (an ES module copy of panel_check),
// as JavaScript of the version `workerData.version` if given.
import { workerData } from 'node:worker_threads';
import { serve } from '../../js/worker.js';

const { default: createModule } = await import(workerData.module);
const { version } = workerData;
serve(
  version === undefined
    ? createModule
    : (options) => createModule({ ...options, cuprite: { ...options.cuprite, version } }),
);
