# Contributing to cuprite_wire

Thank you for your interest in cuprite_wire. Bug reports, questions, documentation fixes and code
are all welcome. This document describes how to contribute and the rules contributions must follow.

## Reporting issues

When reporting a bug, please include:

- a minimal circuit (Rust code) that reproduces it,
- what you expected and what happened (error messages, ERC output, the generated netlist),
- the versions of cuprite_wire, Rust, KiCad and ngspice.

Do not attach files you are not allowed to share, such as vendor SPICE models with restricted
redistribution (see [Licenses](#licenses)). Refer to them by name and where to download them instead.

## Development environment

Using the devcontainer in `.devcontainer/` is recommended. It has everything needed to build and
test: Rust, KiCad 10 (its libraries, `kicad-cli` and pcbnew), ngspice (the CLI and the shared
library), gcc/g++ and Verilator for the XSPICE tests, Xvfb for the pcbnew import check
([`doc/dev/verifying.md`](doc/dev/verifying.md#3-import-into-pcbnew) section 3), and cargo-deny for
the dependency checks. It is based on the `kicad/kicad:10.0` image. CI runs the tests with KiCad 10
on the same image and with KiCad 9 on `rust:trixie` (Debian's KiCad libraries). You may use your own
environment or a customized devcontainer instead, as long as the checks below pass.

If a change needs a new tool on the machine, adding it to the devcontainer is recommended, so that
others get the same environment.

When it starts, the devcontainer prunes `target/` with `cargo xtask sweep`: the build units and
incremental caches unused for 30 days, then the oldest ones until it fits in 10 GB
(`cargo xtask sweep --dry-run` tells what it would remove). cargo-sweep 0.8.0 does not know the layout of
`target/` that cargo 1.100 makes (`xtask/src/sweep.rs`).

## Making changes

1. `main` is protected. Create a topic branch (`git switch -c <topic>`) and open a pull request.
2. Keep a pull request focused on one topic. Update the documentation (`README.md`, `doc/`) together
   with the behavior it describes, and add user-visible changes to the `[Unreleased]` section of
   [`CHANGELOG.md`](CHANGELOG.md) (mark breaking changes with **Breaking:**).
   Public items of `cuprite_wire`, `cuprite_wire_embedded_hal`, `cuprite_wire_ibis` and
   `cuprite_wire_web` need doc comments, with `# Errors` / `# Panics` sections where they apply
   (clippy checks this). `cuprite_wire_kicad_lib` needs the `# Errors` / `# Panics` sections too, but
   not a doc comment on every item.
3. Run the same checks as CI before opening the pull request:

   ```sh
   cargo xtask all
   ```

   It checks the formatting (the default rustfmt settings), runs clippy and rustdoc with warnings
   denied, checks the links between the documents and that `libs/` is what its script generates
   (this needs `python3`), checks the licenses and sources of the dependencies with
   [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) (`deny.toml`), and runs the tests,
   including the ignored tests reading the KiCad libraries and demos. `cargo xtask help` lists the
   tasks and their options (e.g. `cargo xtask test --no-kicad` without a KiCad installation). The
   commands are in `xtask/src/main.rs`; the CI workflow runs the same tasks, and also
   `cargo xtask check` with the minimum supported Rust (`rust-version` in `Cargo.toml`), which `all`
   does not include.

   `all` does not build for WebAssembly either: after changing `crates/web`,
   `examples/web_backup_supply` or `src/spice/shared.rs`, run `cargo xtask wasm` (it needs
   Emscripten, which the devcontainer has; see [`doc/dev/wasm.md`](doc/dev/wasm.md)). It also puts
   the example's page together in `target/web/web_backup_supply/`, to try in a browser. CI runs it
   in its `wasm` job, and the Pages workflow publishes the page from `main`.

   After changing `src/schematic*` or the schematic goldens, run `cargo xtask schematic`: it
   draws them with netlist2svg and netlistsvg (the devcontainer has both) into
   `target/schematic/`, to look at, and fails if a renderer rejects one. CI runs it in its
   `schematic` job.

   The git hooks in `.githooks/` run these checks for you: `pre-commit` checks the formatting
   and refuses to commit to `main`, and
   `pre-push` runs `cargo xtask all` (`SKIP_TESTS=1 git push` skips the tests,
   `git push --no-verify` all the checks). Enable them with
   `git config core.hooksPath .githooks`; the devcontainer does this when it is created. Since the
   checks run on the working tree, `pre-push` refuses to push a branch that is not checked out or
   has changes that are not committed.

   The XSPICE tests building code models run on Linux only (see the platform notes in
   `README.md`); see `.github/workflows/ci.yml` for how CI installs ngspice on Windows and macOS.

4. If a change intentionally alters output, regenerate the expected files (golden netlists and
   compile-error messages) and review the diff. The commands, and the opt-in tests with real
   vendor SPICE models that CI does not run, are in
   [`doc/dev/verifying.md`](doc/dev/verifying.md#1-tests) section 1.

## Supported KiCad versions

The latest stable major version of KiCad and the one before it are supported, and CI tests both. A
new feature may need the latest one, if its documentation says so; what worked with the older one
must keep working.

When a new major version is released, support it and drop the oldest one in the same release of
cuprite_wire, not on the day KiCad is released, so that two versions are supported at any time.
For example, the release that adds KiCad 11 drops KiCad 9:

- Add the new version to, and remove the oldest one from, the `test` job of
  `.github/workflows/ci.yml`. The required checks of the branch protection are named after the
  version, so the maintainer has to update them too.
- Move the devcontainer (`.devcontainer/`) to the image of the new version.
- Update the library directories looked up (`KICAD<n>_SYMBOL_DIR` / `KICAD<n>_FOOTPRINT_DIR`) in
  `crates/kicad_lib/src/resolve.rs`, `tools/` and the documents describing them.
- Run the checks against KiCad in [`doc/dev/verifying.md`](doc/dev/verifying.md) with the new
  version, and record the differences in the documents under `doc/dev/`.
- Update the versions in `README.md`, [`doc/getting_started.md`](doc/getting_started.md) and the
  other documents, and note the dropped version in `CHANGELOG.md` with **Breaking:**.

The format of the netlist is a separate decision: an older format stays as long as the supported
versions read it.

## Report mistakes, do not just document them

When a use of the API can go wrong, make the code report it; a caveat in the documentation is the
last resort. In order of preference:

1. Make it impossible to write, or a compile error (types, macro errors).
2. If it is certainly wrong but only known at run time, return an error (or panic, for a
   programming error in a builder; document it under `# Panics`).
3. If it can be intentional, give a warning that the caller can read as a value (e.g.
   `SpiceNetlist::warnings`), not only in the log. An explicit way to write the intention should
   silence it.
4. If it cannot be detected reliably, document it.

Avoid false positives: a correct circuit must not fail. Test that the mistake is reported, and
that a correct use is not.

### Names are types before they are strings

Users should be able to give what they name (a pin, a net, a part, a parameter) as a value with a type: a
field (`amp.out`), a `Node`, the nodes of a part (`&vin`), a constant. The editor then completes it, and a
mistake is a compile error instead of a run-time one.

Keep a string where the name is known only at run time, such as the pins of a part chosen while the
program runs, or is of something inside a subcircuit that it does not pass out (`"/cc/r_sense"`); a
net or a part is passed out as one of its `ProbePoints` (`ProbePoint`, `ProbePart`). An API usually takes both, through
a sealed trait (`NetRef`, `PartRef`) with `#[diagnostic::on_unimplemented]` to say what it takes. Fix the text of
the compile errors in `tests/ui`.

## Extend what exists before adding to the API

Before adding a new kind of API (an option of a macro, a trait), check whether an existing mechanism can be
extended to do it, and say in the pull request why it cannot, if so. For information added to or replaced in
a part, that is `PartExt`; the options of the macros are only for what the type of a part is. The boundary is
in [`doc/dev/design.md`](doc/dev/design.md#1-part-types-and-instance-overrides) section 1.

## Refactoring aids

The devcontainer also has these tools. CI does not run them, and their findings are hints to
review, not rules.

- `similarity-rs --skip-test -m 10 -t 0.9 .` lists similar functions. Many hits are thin
  wrappers or trait implementations in tests; look for the longer ones.
- `cargo shear` finds unused or misplaced dependencies and source files that no module includes.
- `cargo public-api -p cuprite_wire --simplified` lists the public API (it switches to the nightly
  toolchain for rustdoc JSON by itself). Use it to spot items that should not be public. To compare
  with a release, save the list for both versions and diff the files; its own `diff` subcommand
  checks out each commit in the working tree.
- `cargo semver-checks --workspace --exclude cuprite_wire_kicad_lib` compares the public API with
  the latest release on crates.io and reports breaking changes (before 1.0, "major" means the
  minor version). `cuprite_wire_kicad_lib` is exempt from semver, and `cargo-cuprite` has no
  library, so it is skipped; exclude a crate that has never been published, too. It checks with all
  the features enabled.
- `ast-grep run -l rust -p '$X.unwrap_or_else(|| panic!($$$ARGS))' src crates` searches by syntax, so
  a call over several lines is found, too. Add `-r '<replacement>'`, with the same `$` names, to see a rewrite as a diff, and `-U`
  to apply it. It does not know types: to rename an item or to find its uses, use rust-analyzer.

[cargo-mutants](https://mutants.rs/) tells whether the tests would notice a mistake in the changed code. It
is not in the devcontainer, as it is needed rarely: install it with `cargo install --locked cargo-mutants`
(add `--root <dir>` to keep it out of the Cargo home). 27.1.0 was used as follows:

- Run it on a copy of the repository (`git archive HEAD | tar -x -C <dir>`), limited to a change:
  `cargo mutants --workspace --in-diff <file>`, where the file is the output of `git diff`.
- Limit the tests to those of the changed module (`-- --lib -- <filter>...`), and set
  `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_TEST_DEBUG=0` to build faster. `--iterate` with the same `-o`
  continues a run and skips the mutants caught before.
- A mutant that survives may be caught by a test that was filtered out. Check that before writing one.
- For `crates/macros`, add `--test-package cuprite_wire --baseline=skip`, as most of its tests are in
  `cuprite_wire`. The baseline would test only the mutated package, so run the tests on the copy first. Where
  the unit tests of the macros cover the file, `--test-package cuprite_wire_macros` is enough and much faster.

Some hits were looked at and left as they are:

- cargo-modules is not used to watch for cycles between modules: `--acyclic` (0.28.0) counts a type and its own
  method as a cycle, and the top-level modules of the crate already form one (`circuit`, `erc`, `kicad`,
  `netlist`, `parts`, `spice`, `subcircuit`).
- clippy's `pedantic` group is not used: most of its findings are `#[must_use]` and the style of doc
  comments. Its lints for missing `# Errors` / `# Panics` sections are enabled in the crates.
- The RC filters of `examples/common/` (`RcStage` and the bench of `pwm_dac`) differ in their values and
  structure, and sharing them would change the net names of the examples.
- `StressCheck::new` and `SpiceDeck::probed_node` both check a node for `$`, but treat the ground
  differently and get the net name in different ways.
- The `Display` implementations in `src/error.rs` are long, but are one `match` with an arm per kind.
- `prop` in `tools/generate_basic_library.py` and in `tools/compare_kicad_cli_netlist.py` write different
  layouts.
- The S-expression reader of the KiCad skill (`.claude/skills/kicad/scripts/kicad_lib.py`) is separate
  from `tools/kicad_netlist.py`, so that the skill runs on its own. A fix in one may be needed in the
  other.

## Debugging aids

These are in the devcontainer, too.

- `cargo expand --test supply_pins --features shared-ngspice` prints a test, an example (`--example`) or a
  module of the library (`--lib <module>`) with its macros expanded: what `kicad_part!` and the derives
  generate.
- `rust-gdb --args <test binary> <test name> --exact --test-threads 1` runs one test in gdb, e.g. to get a
  backtrace through libngspice (`src/spice/shared.rs`) after a crash. `cargo test --no-run` with the
  features of the test prints the paths of the test binaries.

## Developer documentation

| Document | Contents |
|---|---|
| [`doc/dev/kicad_netlist_format.md`](doc/dev/kicad_netlist_format.md) | the KiCad netlist format, as observed in KiCad 9 and 10 |
| [`doc/dev/kicad_bom_format.md`](doc/dev/kicad_bom_format.md) | the BOM (CSV) of `kicad-cli sch export bom`, as observed in KiCad 10 |
| [`doc/dev/spice_netlist_format.md`](doc/dev/spice_netlist_format.md) | the SPICE netlist format and ngspice's behavior |
| [`doc/dev/netlistsvg.md`](doc/dev/netlistsvg.md) | how netlistsvg / netlist2svg read the schematic output (`cuprite_wire::schematic`), how to check a drawing, and why the output is shaped as it is |
| [`doc/dev/ibis.md`](doc/dev/ibis.md) | KiCad's IBIS conversion, how to reproduce it, and the design of the IBIS support |
| [`doc/dev/design.md`](doc/dev/design.md) | design decisions about the API and their reasons, by topic |
| [`doc/dev/wasm.md`](doc/dev/wasm.md) | building ngspice for WebAssembly (`tools/build_ngspice_wasm.sh`), linking it into a Rust program, checking `cuprite_wire_web` in Node (`cargo xtask wasm`), CI and GitHub Pages, and the speed of its solvers |
| [`doc/dev/verifying.md`](doc/dev/verifying.md) | the tests and the scripts in `tools/` that check the output against KiCad and ngspice, and generating the basic library |

The user documentation is listed in [`README.md`](README.md#documentation).

In the documents under `doc/`, refer to another document with a link, to the heading if you name a
section. `cargo xtask lint` checks the links.

```md
See [`erc.md`](erc.md#3-rules) section 3.
```

## Language

- Write code comments, commit messages, pull requests and documents (`README.md`, files under
  `doc/`, etc.) in English.
- Localized versions of documents (e.g. `README.ja.md`) are written in their respective languages.

## Authorship and AI assistance

The author of a commit is the person who takes responsibility for it: who understands the change,
can answer questions about it, and maintains it.

- **Commits must have a human author.** Commits authored only by an AI tool will not be merged.
  Using AI tools to write code or documents is fine, but a human must review the result and commit
  it under their own name.
- **Credit AI assistance as a co-author.** When an AI tool contributed substantially to a commit,
  add a `Co-Authored-By:` trailer for it to the commit message, for example:

  ```text
  Co-Authored-By: Claude <noreply@anthropic.com>
  ```

  This is recommended, not enforced; a forgotten trailer is not a reason to reject a contribution.
- **Do not credit AI tools anywhere else.** Leave such notes out of code comments, documentation,
  file headers and generated files. The commit trailer is the only place for them.
- **Single-purpose bots** such as Dependabot may author their own commits. The maintainer who
  merges them takes responsibility for the change.

## Licenses

cuprite_wire is licensed under the [MIT License](LICENSE). By contributing, you agree that your
contribution is licensed under the same terms, and you confirm that you have the right to submit it.

Respect the licenses of everything the project touches. In particular:

- **Do not copy or port KiCad source code** (GPL). Reading it to understand the behavior is fine;
  write the implementation independently.
- **Do not commit KiCad library files** (symbols, footprints, `Simulation_SPICE.sp`) or excerpts of
  them. `kicad_part!` reads them at compile time.
- **Do not commit outputs generated from the KiCad demos** or other third-party projects. Create
  test circuits and expected outputs in this project.
- **Do not commit vendor SPICE models** unless their terms clearly allow redistribution. Write test
  models for the project instead, as in `crates/kicad_lib/tests/fixtures/models/`.
- **Do not quote or reproduce sources without a license statement.** Describe facts (e.g. the
  structure of a file format) in your own words, and list the sources you used, with their licenses,
  in the references of the document, as in
  [`doc/dev/kicad_netlist_format.md`](doc/dev/kicad_netlist_format.md#references).
- **New dependencies** must have licenses compatible with MIT (e.g. MIT, Apache-2.0, BSD).
  `cargo xtask deny` checks them against the licenses allowed in `deny.toml`.
- **AI-generated content** is subject to the same rules. Make sure it does not reproduce code or
  text from sources with incompatible licenses.

The details are in the license sections of
[`doc/kicad_part_macro.md`](doc/kicad_part_macro.md#6-licenses-of-libraries),
[`doc/vendor_models.md`](doc/vendor_models.md#1-licenses-of-vendor-models),
[`doc/dev/kicad_netlist_format.md`](doc/dev/kicad_netlist_format.md#license-notes) and
[`doc/dev/spice_netlist_format.md`](doc/dev/spice_netlist_format.md#license-notes).
