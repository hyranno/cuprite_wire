// The functions the panel calls (src/host.rs), linked into the module with `--js-library`. They
// call the object the worker gives the module as its option `cuprite` (worker.js), with the arrays
// of the module's memory as Float64Array views.

addToLibrary({
  // Returns the length of the message of an error written to `error` (0 if none): an exception
  // thrown through the module would abort it without the message.
  cuprite_web_begin__deps: ['$UTF8ToString', '$stringToUTF8', '$lengthBytesUTF8'],
  cuprite_web_begin: (names, namesLength, interval, values, count, error, errorCapacity) => {
    try {
      const { version, controls, reads } = JSON.parse(UTF8ToString(names, namesLength));
      // This file is linked from the crate the module is built with, while the page serves a
      // copy of worker.js: they may come from different versions.
      const served = Module['cuprite'].version;
      if (served !== version) {
        throw new Error(
          `the module was built with cuprite_wire_web ${version}, but its JavaScript (js/) is ` +
            `version ${served}: serve the js/ of the version the module is built with`,
        );
      }
      const start = values >>> 3;
      Module['cuprite'].begin(controls, reads, interval, HEAPF64.subarray(start, start + count));
      return 0;
    } catch (thrown) {
      const message = String(thrown?.message ?? thrown) || 'error';
      stringToUTF8(message, error, errorCapacity);
      return Math.min(lengthBytesUTF8(message), errorCapacity - 1);
    }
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
