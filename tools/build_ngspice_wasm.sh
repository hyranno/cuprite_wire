#!/bin/sh
# Builds ngspice as a static library for wasm32-unknown-emscripten (libngspice.a), to link into a
# Rust program using `SharedNgspice` in WebAssembly. See doc/dev/wasm.md for the reasons of each
# step and doc/spice_netlist_usage.md for linking it.
#
# Usage: tools/build_ngspice_wasm.sh [--klu] [SOURCE_DIR [BUILD_DIR]]
#
#   SOURCE_DIR  an unpacked ngspice release (default: /opt/ngspice-src, the devcontainer's)
#   BUILD_DIR   where to copy and build it (default: target/ngspice-wasm, or
#               target/ngspice-wasm-klu with --klu); it is replaced
#   --klu       include the KLU solver (LGPL 2.1), which a deck enables with `.options klu`
#
# Needs Emscripten (emconfigure, emmake and emcc on PATH, as in the devcontainer) with a writable
# cache: set EM_CACHE to a copy of it if the installation is read-only. The library is written to
# BUILD_DIR/src/.libs/libngspice.a.
set -eu

klu=no
if [ "${1-}" = --klu ]; then
  klu=yes
  shift
fi
case "${1-}" in -*)
  sed -n '6,15s/^# \{0,1\}//p' "$0" >&2
  exit 2
esac
repo=$(cd "$(dirname "$0")/.." && pwd)
src=${1:-/opt/ngspice-src}
# KLU is off unless a deck sets `.options klu` (ngspice 44), and was no faster at 50 nodes.
if [ "$klu" = yes ]; then
  build=${2:-$repo/target/ngspice-wasm-klu}
  klu_flag=
else
  build=${2:-$repo/target/ngspice-wasm}
  klu_flag=--disable-klu
fi

[ -f "$src/configure" ] || { echo "error: $src is not an ngspice source tree" >&2; exit 1; }
command -v emconfigure >/dev/null || { echo "error: emconfigure is not on PATH" >&2; exit 1; }
cache=${EM_CACHE:-$(em-config CACHE)}
if ! { [ -d "$cache" ] && [ -w "$cache" ]; }; then
  echo "error: the Emscripten cache $cache is not writable; set EM_CACHE to a writable copy" >&2
  exit 1
fi

# Rust's emscripten target uses WebAssembly exceptions (and so WebAssembly setjmp/longjmp):
# ngspice must too, or the link fails on emscripten_longjmp.
flags="-O2 -fwasm-exceptions"

rm -rf "$build"
mkdir -p "$(dirname "$build")"
# -a keeps the timestamps: with newer copies of configure.ac, make would rerun automake.
cp -a "$src" "$build"
cd "$build"
# Without XSPICE, time points asked for within 5e-5 of the largest time step of each other are taken
# as one, which loses the edges of a co-simulated device: take the limit of the build with XSPICE, the
# one of the shared library elsewhere.
dctran=src/spicelib/analysis/dctran.c
sed -i 's/ckt->CKTminBreak=ckt->CKTmaxStep\*5e-5;/ckt->CKTminBreak = 10.0 * ckt->CKTdelmin;/' "$dctran"
if [ "$(grep -c 'CKTminBreak = 10\.0 \* ckt->CKTdelmin;' "$dctran")" -ne 3 ] ||
  grep -q 'CKTminBreak *= *ckt->CKTmaxStep' "$dctran"; then
  echo "error: $dctran does not set CKTminBreak as expected: see doc/dev/wasm.md section 1" >&2
  exit 1
fi
# XSPICE (code models are shared libraries), OSDI (loads shared libraries), OpenMP (threads),
# X11, readline and FFTW are not available or not needed in WebAssembly.
emconfigure ./configure --with-ngshared --disable-shared --enable-static $klu_flag \
  --disable-xspice --disable-osdi --disable-openmp --without-x --with-readline=no --with-fftw3=no \
  CFLAGS="$flags" CXXFLAGS="$flags" LDFLAGS=-fwasm-exceptions
# --with-ngshared builds libngspice with libtool's -shared, which emscripten's libtool refuses.
sed -i 's/^libngspice_la_CFLAGS = -shared$/libngspice_la_CFLAGS = -static/;
  s/^libngspice_la_LDFLAGS = -shared -lstdc++/libngspice_la_LDFLAGS = -static/' src/Makefile
if grep -q '^libngspice_la_\(C\|LD\)FLAGS = -shared' src/Makefile; then
  echo "error: src/Makefile still builds a shared libngspice" >&2
  exit 1
fi
# HICUM's cppduals specializes std::is_compound, an error in recent clang.
emmake make -j"$(nproc)" STATIC=-static CXXFLAGS="$flags -Wno-invalid-specialization"

echo "built $build/src/.libs/libngspice.a"
