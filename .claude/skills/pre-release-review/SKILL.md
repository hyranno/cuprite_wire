---
name: pre-release-review
description: Review what changed in cuprite_wire since the last release, before the next one - `code` looks for needed fixes and worthwhile refactoring, `docs` for documents and comments to tidy. Use when the user asks for the review before a release, or for either half of it. Releasing itself is the `release` skill.
argument-hint: code | docs
---

# Review before a release

Three pieces of work, each in a context of its own, in this order:

1. `/pre-release-review code`: fixes and refactoring. First, because it changes what the
   documents describe, and the public API that decides the next version.
2. `/pre-release-review docs`: documents and comments.
3. `/release`

Do only the half given as the argument. Without one, do the first half that has no valid record
(see "Record"). Do not go on to the next piece in the same context.

## Scope

- The range is the last release to `main`: `git log --oneline vPREV..main`, `git diff vPREV..main --stat`.
  Look at the code or document around a change too: what was fine before may have outgrown its place.
- Read `.scratch.local/plan/backlog/` first. Do not redo the reviews listed in `done.md` for the
  range they cover, and do not reopen `decisions.md`. Check whether a condition in `revisit.md`
  is now met.
- "Nothing to do" is a valid result. Do not make changes to have something to show.

## `code`

- Needed fixes: bugs, missing error handling, mistakes that are only documented where they could be
  detected, missing tests.
- Worthwhile refactoring: duplication, functions and modules that have grown too long, items that
  should not be public, names that do not match their neighbors. The tools, and the hits already
  looked at and left, are in "Refactoring aids" of `CONTRIBUTING.md`.
- Confirm a suspected bug with a failing test before fixing it.

## `docs`

- `README.md`, `doc/`, `doc/dev/`, `CONTRIBUTING.md`, the localized versions, the doc comments and
  comments in the code, `[Unreleased]` in `CHANGELOG.md`, and the skills in `.claude/skills/`.
- Look for: text that no longer matches the code, sections that have grown too long or sit in the
  wrong document, duplicated explanations, progress or history outside `CHANGELOG.md`, comments that
  repeat the code, broken links.
- A bug found here goes to the user as a finding, not into the same pull request.

## Working through it

1. Survey first, and report the findings with a recommendation for each: fix, leave, or ask.
2. If the work is short, do it. If it is long, write a plan to `.scratch.local/plan/plan.md` with a
   state line (状態) and work through it, asking the user to `/clear` between the phases. If the plan
   itself gets long, move the phases to files of their own next to it and keep `plan.md` as the index.
   If `plan.md` already holds another plan, ask the user first.
3. Pull requests follow the `pull-request` skill, one topic each.

## Record

When all pull requests of this half are merged (or nothing was to be done), close the plan, add what
was looked at and what was left to `done.md`, and set the entry of this half in
`.scratch.local/plan/release-review.json`, keeping the other one:

```json
{
  "code": { "commit": "<full hash of main>" },
  "docs": { "commit": "<full hash of main>", "skipped": "<reason>" }
}
```

- `commit` is the `main` the review covers, including its own pull requests.
- `skipped` is only for a half that the user decided to skip. Never decide that yourself.
- An entry is valid while its commit is not part of the last release, so nothing needs to be reset
  after a release. `guard-git-push.py` refuses to create a `release-X.Y.Z` branch without two valid
  entries.

Then end with the next command for the user: `/clear`, followed by `/pre-release-review docs` or `/release`.
