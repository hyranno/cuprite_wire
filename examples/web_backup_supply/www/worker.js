// The Web Worker running the module built from src/main.rs (web_backup_supply.js and .wasm).
import createModule from './web_backup_supply.js';
import { serve } from './cuprite/worker.js';

serve(createModule);
