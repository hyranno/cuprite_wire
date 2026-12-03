// The worker of the tests: serves the module named by the page (an ES module copy of panel_check).
import { workerData } from 'node:worker_threads';
import { serve } from '../../js/worker.js';

const { default: createModule } = await import(workerData.module);
serve(createModule);
