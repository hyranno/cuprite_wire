// A Service Worker adding the headers of cross-origin isolation (COOP and COEP) to the page and its
// workers, for hosts that cannot set headers (e.g. GitHub Pages): the shared memory between the
// page and the worker needs them. Registered by ensureCrossOriginIsolated (client.js); the same idea
// as coi-serviceworker.
//
// Only documents and worker scripts need the headers. Other requests (the scripts the worker
// imports, the `.wasm` of the module) are left to the browser: same-origin resources need no
// headers, and a response rebuilt here breaks the streaming compilation of the `.wasm` ("wasm
// streaming compile failed ... Response body loading was aborted" in Chrome, which then compiles
// it from a buffer).
const DESTINATIONS = new Set(['document', 'iframe', 'worker', 'sharedworker']);

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));
self.addEventListener('fetch', (event) => {
  const request = event.request;
  if (!DESTINATIONS.has(request.destination)) return;
  if (request.cache === 'only-if-cached' && request.mode !== 'same-origin') return;
  event.respondWith(
    fetch(request).then((response) => {
      if (response.status === 0) return response;
      const headers = new Headers(response.headers);
      headers.set('Cross-Origin-Embedder-Policy', 'require-corp');
      headers.set('Cross-Origin-Opener-Policy', 'same-origin');
      headers.set('Cross-Origin-Resource-Policy', 'cross-origin');
      return new Response(response.body, { status: response.status, statusText: response.statusText, headers });
    }),
  );
});
