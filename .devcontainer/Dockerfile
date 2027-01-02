# KiCad 10 (kicad-cli, pcbnew and its Python module, the symbol and footprint libraries) on Debian trixie.
# CI also tests with KiCad 9 (Debian's packages on rust:trixie).
FROM kicad/kicad:10.0

ENV LANG=C.UTF-8
ENV LC_CTYPE=C.UTF-8
ENV PYTHONIOENCODING=utf-8

# The image's default user is `kicad`; the devcontainer runs as root.
USER root
SHELL ["/bin/bash", "-c"]

# pkg-config and libssl-dev build cargo-public-api below, which links OpenSSL through curl
# (crates-index); rust:trixie had them.
# gdb is what rust-gdb of the toolchain runs; jq and ripgrep are for looking at JSON and searching.
RUN \
  apt-get update && \
  apt-get install -y -q --no-install-recommends \
    build-essential \
    ca-certificates \
    curl \
    gdb \
    jq \
    libngspice0 \
    libssl-dev \
    ngspice \
    pkg-config \
    ripgrep \
    verilator \
    xz-utils \
    xvfb \
  && \
# clean up
  apt-get clean && \
  rm -rf /var/lib/apt/lists/*

# Rust, installed where the rust images put it.
ENV RUSTUP_HOME=/usr/local/rustup
ENV CARGO_HOME=/usr/local/cargo
ENV PATH=/usr/local/cargo/bin:$PATH
RUN \
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | \
    sh -s -- -y --no-modify-path --profile minimal --default-toolchain stable \
      --component rustfmt,clippy,rust-analyzer && \
  chmod -R a+w "$RUSTUP_HOME" "$CARGO_HOME"

# Let the ngspice CLI work where /tmp is read-only (see tmpfile_shim.c).
# The wrapper preloads the shim for ngspice only, not for every process.
COPY tmpfile_shim.c /tmp/tmpfile_shim.c
RUN \
  gcc -shared -fPIC -O2 -o /usr/local/lib/libtmpfile_shim.so /tmp/tmpfile_shim.c && \
  rm /tmp/tmpfile_shim.c && \
  printf '%s\n' \
    '#!/bin/sh' \
    'LD_PRELOAD="/usr/local/lib/libtmpfile_shim.so${LD_PRELOAD:+:$LD_PRELOAD}" exec /usr/bin/ngspice "$@"' \
    > /usr/local/bin/ngspice && \
  chmod +x /usr/local/bin/ngspice

# Emscripten and the ngspice source, to build ngspice to WebAssembly (the co-simulation in a
# browser). The ngspice version is that of libngspice0 above (Debian trixie). emsdk unpacks its
# archives as root, which fails to keep their owners: TAR_OPTIONS stops it trying.
# emcc and emconfigure are on PATH (with the config activate writes); node is the one emsdk
# installs. CI reads the three ARG lines (.github/actions/setup-wasm): keep them in this form.
ENV EMSDK=/opt/emsdk
ARG EMSDK_VERSION=7.0.1
ARG NGSPICE_VERSION=44.2
ARG NGSPICE_SHA256=e7dadfb7bd5474fd22409c1e5a67acdec19f77e597df68e17c5549bc1390d7fd
RUN \
  mkdir -p "$EMSDK" && \
  curl -sSfL "https://github.com/emscripten-core/emsdk/archive/refs/tags/$EMSDK_VERSION.tar.gz" | \
    tar -xz -C "$EMSDK" --strip-components 1 --no-same-owner && \
  TAR_OPTIONS=--no-same-owner "$EMSDK/emsdk" install "$EMSDK_VERSION" && \
  "$EMSDK/emsdk" activate "$EMSDK_VERSION" && \
  rm -rf "$EMSDK/downloads" && \
  ln -s "$EMSDK"/node/*/bin/node /usr/local/bin/node && \
  curl -sSfL -o /tmp/ngspice.tar.gz \
    "https://downloads.sourceforge.net/project/ngspice/ng-spice-rework/old-releases/$NGSPICE_VERSION/ngspice-$NGSPICE_VERSION.tar.gz" && \
  echo "$NGSPICE_SHA256  /tmp/ngspice.tar.gz" | sha256sum -c - && \
  mkdir -p /opt/ngspice-src && \
  tar -xzf /tmp/ngspice.tar.gz -C /opt/ngspice-src --strip-components 1 --no-same-owner && \
  rm /tmp/ngspice.tar.gz && \
  rustup target add wasm32-unknown-emscripten && \
  chmod -R a+w "$RUSTUP_HOME"
ENV EM_CONFIG=/opt/emsdk/.emscripten
ENV PATH=$PATH:/opt/emsdk/upstream/emscripten

# The renderers of the schematic output (doc/schematic.md), with the npm of emsdk's node:
# netlist2svg, and netlistsvg, which reads the same JSON. `cargo xtask schematic`
# runs both. CI reads the versions on the next line: keep it in this form.
ARG SCHEMATIC_RENDERERS="@johnnycubides/netlist2svg@1.2.1 netlistsvg@1.0.2"
RUN \
  "$EMSDK"/node/*/bin/npm install -g --prefix /usr/local $SCHEMATIC_RENDERERS && \
  "$EMSDK"/node/*/bin/npm cache clean --force

# Refactoring and debugging aids (not run by CI, see CONTRIBUTING.md): duplicate detection, unused
# dependencies and the public API.
# cargo-public-api builds rustdoc JSON, which needs a nightly toolchain.
# cargo-semver-checks compares the public API with a release for breaking changes.
# cargo-deny checks the dependencies (`cargo xtask deny`); the same version as the CI workflows.
# cargo-expand shows what the macros generate.
# ast-grep searches and rewrites code by its syntax. Only the binary of that name is installed: its
# short name, sg, would hide the sg command of Debian (run a command with another group).
# resvg converts the drawings of `cargo xtask schematic` to PNG, to look at them
# (doc/dev/netlistsvg.md section 4).
RUN \
  cargo install --locked \
    similarity-rs@0.5.0 \
    cargo-shear@1.14.1 \
    cargo-public-api@0.52.0 \
    cargo-semver-checks@0.51.0 \
    cargo-deny@0.22.0 \
    cargo-expand@1.0.132 \
    resvg@0.51.0 \
  && \
  cargo install --locked --bin ast-grep ast-grep@0.51.4 && \
  rustup toolchain install nightly --profile minimal && \
  rm -rf "$CARGO_HOME/registry"
# Keep the cargo config read-only for sandboxed tools (e.g. Claude Code): an existing file
# can be protected, a missing one could be created.
RUN touch "$CARGO_HOME/config.toml"
