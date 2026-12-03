// The functions the panel calls (src/host.rs), linked into the module with `--js-library`. They
// call the object the worker gives the module as its option `cuprite` (worker.js), with the arrays
// of the module's memory as Float64Array views.

addToLibrary({
  cuprite_web_begin__deps: ['$UTF8ToString'],
  cuprite_web_begin: (names, namesLength, interval, values, count) => {
    const { controls, reads } = JSON.parse(UTF8ToString(names, namesLength));
    const start = values >>> 3;
    Module['cuprite'].begin(controls, reads, interval, HEAPF64.subarray(start, start + count));
  },
  cuprite_web_speed: () => Module['cuprite'].speed(),
  cuprite_web_now: () => Module['cuprite'].now(),
  cuprite_web_wait: (seconds) => Module['cuprite'].wait(seconds),
  cuprite_web_exchange: (time, reads, readsLength, lag, shifted, values, count) => {
    const readsStart = reads >>> 3;
    const valuesStart = values >>> 3;
    Module['cuprite'].exchange(
      time,
      HEAPF64.subarray(readsStart, readsStart + readsLength),
      lag,
      shifted,
      HEAPF64.subarray(valuesStart, valuesStart + count),
    );
  },
});
