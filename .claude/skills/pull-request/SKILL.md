---
name: pull-request
description: Take a change of cuprite_wire from a topic branch to a merged pull request - branch, checks before the push, push, `gh pr create`, watching CI and reading its failures, and returning to `main` after the merge. Use before committing or pushing in this repository, when opening a PR, when CI of a PR fails, or when the user says that a PR is merged.
---

# Pull requests of cuprite_wire

Claude commits, pushes the topic branch, opens the PR and fixes what CI finds. The user merges.
The rules for a change are in `CONTRIBUTING.md`; this skill is the order of the steps and what
the sandbox and the permissions of Claude Code add to them.

## 1. Branch

- Never commit to `main`. From an up-to-date `main`: `git switch -c <topic>`. From `origin/main`,
  add `--no-track` (`.git/config` is read-only in the sandbox).
- Check `git branch --show-current` afterwards: a switch can fail after creating the branch, and
  leave `HEAD` on the old one.
- `.claude/skills` and `.claude/hooks` are read-only in the sandbox. An operation that rewrites
  files there (`checkout`, `switch`, `cherry-pick`) fails, possibly halfway. If the trees are the
  same, move only the refs (`git symbolic-ref HEAD refs/heads/<branch>`); otherwise ask the user
  to run it. Give the user changes of these files as drafts to copy, then commit them.

## 2. Before the PR

Check against `CONTRIBUTING.md`:

1. "Making changes": one topic; `README.md` and `doc/` updated; user-visible changes under
   `[Unreleased]` in `CHANGELOG.md`, breaking ones with **Breaking:**.
2. "Making changes", again: the checks that `cargo xtask all` does not include (WebAssembly, the
   schematic renderers), and the vendor model tests (`doc/dev/verifying.md` section 1), if the
   change touches what they cover.
3. "Report mistakes, do not just document them" and "Extend what exists before adding to the
   API", for a change of the API.
4. "Licenses": nothing copied from KiCad, its libraries or demos, or vendor models.

## 3. Commit

- Stage files by name. The sandbox puts placeholders (`.bashrc`, `.mcp.json`, `.claude/agents`,
  ...) at the repository root, so `git add -A` and `git add .` are denied by a hook.
- The `pre-commit` hook checks the formatting. Look at `git log -1` after committing. If the
  commit was rejected, fix the cause and run `git commit` again, never `--amend`: that would
  rewrite the commit before it.
- End the message with the `Co-Authored-By` trailer.

## 4. Push

The `pre-push` hook runs `cargo xtask all` on the working tree, so commit everything first. Use
a timeout of 600000 ms: it takes minutes after a toolchain update or a sweep of `target/`.

```bash
git push origin <branch>      # not -u: .git/config is read-only
```

- To save time, run `cargo xtask test`, `cargo xtask fmt lint deny` and the vendor tests
  (`cargo test --all-features --test vendor_ibis --test vendor_models`) as parallel calls on the
  committed state. When all have passed, `SKIP_TESTS=1 git push origin <branch>` of that same
  commit skips only the tests.
- Do not get past a failing check with `--no-verify` (a hook denies it).
- Force push only as `git push --force-with-lease --force-if-includes origin <branch>`. Do not
  disguise a command to get around a denial.
- "Authentication failed", 401 or 403: the login of `gh` is missing (a rebuilt devcontainer) or
  its token has expired. Ask the user to log in.
- **`.github/workflows/`**: the remote rejects pushes of commits that change it, because Claude's
  token deliberately lacks the permission. Edit and commit as usual, on a branch of its own
  (stacked on the feature branch if it needs its code), ask the user to push that branch, and
  open the PR yourself. If a CI job is renamed, tell the user to update the required checks of
  the branch protection.

## 5. Open the PR

```bash
gh pr create --title "..." --body "..."
```

Not `--fill`: it copies the commit trailer into the body, and AI tools are credited only in
commits. Get the text right the first time, as `gh pr edit` is denied. Write it in English.

## 6. Watching CI

1. Run `gh pr checks <n>` until it lists the jobs. Just after the PR is opened it says "no checks
   reported", and `--watch` would exit at once.
2. Run `gh pr checks <n> --watch` in the background, without a pipe. End the turn with one short
   line and wait for the notification: no `sleep`, no filler calls.
3. **Judge by the list, not by the exit code**: it was 0 with a failed job more than once. Read
   the output of the task (or run `gh pr checks <n>`) and look for `fail` before reporting.
4. If a job failed, read its log, fix the cause, and push again without waiting to be asked.
   Windows, macOS and KiCad 9 are tested only by CI.

```bash
# allowed domains: results-receiver.actions.githubusercontent.com, *.blob.core.windows.net
XDG_CACHE_HOME=$TMPDIR/cache gh run view --job <job id> --log-failed
```

- A macOS job that fails after about 15 minutes with no steps and an empty log never ran: GitHub
  had no runner (`gh run view <run>` says "The job was not acquired by Runner"). It is not a
  problem of the code. `gh run rerun` is denied: ask the user for `gh run rerun <run> --failed`.
- The security audit (`audit.yml`) is not a required check. Report a new advisory to the user; it
  need not be fixed in the PR.
- To run clippy for Windows or macOS here: `RUSTUP_HOME=$TMPDIR/rustup rustup toolchain install
  <version> --target <target>` (allowed domain: `static.rust-lang.org`), then `cargo +<version>
  clippy --target <target>` with the same `RUSTUP_HOME` and a `CARGO_TARGET_DIR` of its own.

## 7. After the merge

The user merges. Then return to `main` by moving the refs only, which also works when the PR
changed the read-only files under `.claude/`:

```bash
git fetch origin
git diff origin/main --stat      # must be empty: the working tree equals the merge
```

Only if it is empty:

```bash
git update-ref refs/heads/main origin/main && git symbolic-ref HEAD refs/heads/main && git reset --mixed origin/main
git branch -d <branch>           # "could not lock config file" is harmless
```

If it is not empty (e.g. another PR was merged in between), look at the difference first. If it
does not touch `.claude/`, `git switch main && git merge --ff-only origin/main` works; otherwise
ask the user to run it.
