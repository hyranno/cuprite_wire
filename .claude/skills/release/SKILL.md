---
name: release
description: Release a new version of the cuprite_wire workspace crates (cuprite_wire, cuprite_wire_macros, cuprite_wire_kicad_lib, cuprite_wire_embedded_hal, cuprite_wire_ibis, cuprite_wire_web, cargo-cuprite) to crates.io and GitHub. Use when preparing or performing a release - version bump, goldens, CHANGELOG, package checks, the release PR and the tag - or when checking the public API against the previous release.
---

# Releasing cuprite_wire

All crates of the workspace are released together with the same version. Pushing a tag
`vX.Y.Z` runs `.github/workflows/release.yml`: CI, then `cargo publish --workspace`
(crates.io trusted publishing), then the GitHub release with generated notes.

The release is one PR on a topic branch (`release-X.Y.Z`). Claude pushes the branch and opens
the PR; the user merges it and pushes the tag.

## Before the checklist

Create the branch first (`git switch -c release-X.Y.Z`; rename it if step 1 changes the version).
A hook denies it while a review of the `pre-release-review` skill is missing: stop and tell the user.
Then look at what was merged after the reviews, `git log --oneline <commit>..main` for both commits in
`.scratch.local/plan/release-review.json`, and ask the user if any of it needs a review. The pull
requests of the `docs` review itself do not.

## Checklist

1. **Review `[Unreleased]` in `CHANGELOG.md`.** Read it through. Compare the public API with the
   previous release and check that every removed or changed item is under a Breaking/Changed
   entry (see "Public API diff" and "Semver checks" below). Pick the version: before 1.0, a
   breaking change bumps the minor version.
2. **Bump the version** in the root `Cargo.toml`: `workspace.package.version` and the five
   `workspace.dependencies` entries (`cuprite_wire`, `cuprite_wire_ibis`,
   `cuprite_wire_kicad_lib`, `cuprite_wire_macros`, `cuprite_wire_web`). Then `cargo update --workspace` to update `Cargo.lock`.
   Also `VERSION` in `crates/web/js/layout.js` (the module checks the JavaScript against it;
   `crates/web/tests/js_version.rs` fails until it matches), and the version of `cuprite_wire`
   in the text of `doc/vendor_models.md` section 2 (nothing checks it).
3. **Regenerate the goldens**, which contain `(tool "cuprite_wire X.Y.Z")`:
   ```bash
   UPDATE_GOLDEN=1 cargo test --workspace
   UPDATE_GOLDEN=1 CUPRITE_VENDOR_MODELS_DIR=/workspace/.scratch.local/vendor_models cargo test --workspace --all-features
   ```
   Check that `git diff tests/golden` changes only the version.
4. **Cut the CHANGELOG**: rename `[Unreleased]` to `[X.Y.Z] - YYYY-MM-DD`, add an empty
   `[Unreleased]` above it, and update the comparison links at the bottom
   (`[Unreleased]: .../compare/vX.Y.Z...HEAD`, `[X.Y.Z]: .../compare/vPREV...vX.Y.Z`).
5. **Check the packages** (see "`cargo package`" below) and the docs.rs rendering:
   `RUSTDOCFLAGS="--cfg docsrs" cargo +nightly doc -p cuprite_wire --features ibis,shared-ngspice --no-deps`
   and `RUSTDOCFLAGS="--cfg docsrs" cargo +nightly doc -p cuprite_wire_web --no-deps`
   (the settings of `[package.metadata.docs.rs]`; nightly is in the devcontainer).
6. **Run the usual checks**: `cargo xtask all` (the checks of CI; the pre-push hook runs it
   too), and the tests with the vendor models, which CI does not run:
   `CUPRITE_VENDOR_MODELS_DIR=/workspace/.scratch.local/vendor_models cargo test --workspace --all-features`.
7. **Open the PR.** After the user merges it, update local `main` and create the tag locally:
   `git tag vX.Y.Z <merge commit>` (a lightweight tag on the merge commit, like the earlier
   ones). The user pushes it
   (`git push origin vX.Y.Z`).
8. **Verify**: the Release workflow succeeded, all crates show the new version on crates.io, the
   GitHub release exists, and docs.rs built the docs.

## Public API diff

`cargo public-api` is on PATH. Do not use its `diff` subcommand (it checks out commits in the
working tree). Instead list both versions and diff the files:

```bash
mkdir -p $TMPDIR/prev && git archive vPREV | tar -x -C $TMPDIR/prev
(cd $TMPDIR/prev && cargo public-api -p cuprite_wire --simplified) > $TMPDIR/api-prev.txt
cargo public-api -p cuprite_wire --simplified > $TMPDIR/api-new.txt
diff $TMPDIR/api-prev.txt $TMPDIR/api-new.txt
```

Use no features for both, and repeat for the other public crates as needed
(`cuprite_wire_kicad_lib` is exempt from semver; see its crate docs).

## Semver checks

`cargo semver-checks` is on PATH. It compares with the latest release on crates.io and lists the
breaking changes, which the text diff above can miss (e.g. a removed derive, a new variant of an
exhaustive enum). In the sandbox, `/usr/local/cargo/config` cannot be read, so give it another
`CARGO_HOME` (it downloads the baseline there, about 20 seconds):

```bash
CARGO_HOME=$TMPDIR/cargo-home cargo semver-checks --workspace --exclude cuprite_wire_kicad_lib
```

`cargo-cuprite` has no library, so it is skipped.
Exclude a crate that has never been published (`--exclude <crate>`; otherwise it fails with
"not found in registry"). Proc-macro crates are skipped. Before 1.0, "requires new major
version" means a minor bump.

## Gotchas

- **`cargo package`**: in the sandbox, the untracked `.gitmodules` at the repository root cannot
  be read and packaging fails. Package a clean copy instead (needs the network, about a minute):
  ```bash
  rm -rf $TMPDIR/pkg && mkdir -p $TMPDIR/pkg && git archive HEAD | tar -x -C $TMPDIR/pkg
  cd $TMPDIR/pkg && git init -q && git add -A && git commit -qm pkg && cargo package --workspace --exclude external_parts
  ```
  `external_parts` (`tests/external_parts`, not published) reads fixtures outside its package.
- **Tag push**: a tag ruleset restricts tag creation, so the user pushes the tag.
- **A crate never published before**: crates.io trusted publishing cannot do the first publish
  (403), and the user can publish only that crate by hand: the other crates accept only trusted
  publishing (403 "New versions of this crate can only be published using Trusted Publishing").
  If the new crate depends on no workspace crate whose new version is not on crates.io yet,
  have the user publish it by hand from the release commit (`cargo publish -p <crate>` with
  their API token, scope `publish-new`) before pushing the tag. Otherwise (`cargo publish`
  fails with "failed to select a version for the requirement"), push the tag first: the
  workflow publishes in dependency order and fails at the new crate, possibly before some
  others, and creates no GitHub release. Then the user publishes the new crate by hand and
  retries the workflow (next item). Either way, the user also configures its trusted publisher
  on crates.io (repository `hyranno/cuprite_wire`, workflow `release.yml`, and environment
  `crates-io` as the other crates).
- **Retrying a failed release**: re-running the failed job uses the workflow of the tag, so fix
  the cause on `main` and run the workflow by hand: `gh workflow run release.yml -f tag=vX.Y.Z`.
  It skips the CI jobs and the versions already on crates.io, and then creates the GitHub release.
  The user runs it: `gh workflow run` and `gh run rerun` are denied to Claude.
- **A macOS job that fails with an empty log** never ran, because GitHub had no runner. See
  "Watching CI" in the `pull-request` skill.
- **Pushing, the PR and its CI**, also for changes of `.github/workflows/` (which the user
  pushes): see the `pull-request` skill.
- **Old toolchains** (e.g. checking the MSRV):
  `RUSTUP_HOME=$TMPDIR/rustup rustup toolchain install <ver> --profile minimal`
  (allowed domain: `static.rust-lang.org`). It then fails to write `/usr/local/cargo/bin`
  (read-only), but the toolchain is installed. Check as the msrv job of CI does:
  `RUSTUP_HOME=$TMPDIR/rustup CARGO_TARGET_DIR=$TMPDIR/target-msrv cargo +<ver> xtask check`.
