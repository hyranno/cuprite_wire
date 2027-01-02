#!/usr/bin/env python3
"""PreToolUse hook for Bash: stop git commands that do damage or skip a step by accident.

Policy:
- A force push is allowed only as `--force-with-lease ... --force-if-includes`.
  With both, git itself rejects the push when the remote branch has commits
  that never reached the local reflog (pushed from another machine or by
  someone else), so nothing is discarded without having been seen first.
- Plain `--force`, `-f` and `+refspec` are denied with a hint to use the form
  above.
- `--no-verify` is denied for `git push` and `git commit` (there also `-n`): it
  skips the checks of `.githooks/`, whose failures are to be fixed.
- `git add` of the whole project (`-A`, `.`) is denied: the sandbox puts
  placeholder devices (`.bashrc`, `.mcp.json`, `.claude/agents`, ...) at the
  repository root, which are not files of the project. Other repositories (e.g.
  a copy in $TMPDIR) are not restricted. Where the hook cannot tell the
  directory (`cd "$DIR"`), it allows the command.
- Creating a branch `release-X.Y.Z` is denied until both reviews of the
  `pre-release-review` skill are recorded for the commits since the last release.
- Everything else, including commands this hook cannot parse, is passed
  through to the normal permission flow. This is a guard against accidents,
  not against deliberate evasion; it never asks.

Branch protection (main) is enforced by GitHub and which repositories can be
pushed to at all by the GitHub token, not by this hook.
"""

import io
import json
import os
import re
import shlex
import subprocess
import sys

# A token of these characters ends a command. The lexer joins them (`&&` and a newline are one token).
SEPARATOR_RE = re.compile(r"[();|&\n]+")
# git global options that take a separate argument
GIT_GLOBAL_WITH_ARG = {"-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path"}
# git push options that take a separate argument
PUSH_WITH_ARG = {"-o", "--push-option", "--repo", "--receive-pack", "--exec"}
HEREDOC_RE = re.compile(
    r"(?<!<)<<(?!<)(-?)\s*(?:'([^']*)'|\"([^\"]*)\"|\\?([A-Za-z_][A-Za-z0-9_]*))"
)
# git commit options that take a separate argument
COMMIT_WITH_ARG = {
    "--message", "--file", "--author", "--date", "--template", "--reuse-message",
    "--reedit-message", "--fixup", "--squash", "--trailer", "--cleanup", "--pathspec-from-file",
}
# Short options of git commit whose argument is the rest of the token, or the next token for the
# first group.
COMMIT_SHORT_WITH_ARG = "mFCct"
COMMIT_SHORT_WITH_OPTIONAL_ARG = "uS"
MAX_DEPTH = 5
RELEASE_BRANCH_RE = re.compile(r"release-\d+\.\d+\.\d+\S*")
# The options of git switch and git checkout that create a branch
CREATE_BRANCH = {"-c", "-C", "--create", "--force-create", "-b", "-B"}
REVIEW_RECORD = ".scratch.local/plan/release-review.json"
SAFE_FORM = "git push --force-with-lease --force-if-includes ..."
ADD_REASON = (
    "would stage the sandbox's placeholder devices at the repository root; name the changed files "
    "or directories (`git add src tests doc`)."
)
NO_VERIFY_REASON = (
    "--no-verify skips the checks of .githooks/. Fix what they report instead; after running the "
    "tests of the same commit, `SKIP_TESTS=1 git push ...` skips only the tests."
)


def strip_heredocs(command):
    """Drop here-document bodies; they are data, not commands."""
    kept, pending = [], []
    for line in command.split("\n"):
        if pending:
            strip_tabs, delim = pending[0]
            if (line.lstrip("\t") if strip_tabs else line) == delim:
                pending.pop(0)
            continue
        kept.append(line)
        for m in HEREDOC_RE.finditer(line):
            delim = next(g for g in m.groups()[1:] if g is not None)
            pending.append((m.group(1) == "-", delim))
    return "\n".join(kept)


class CommandText(io.StringIO):
    """Keeps the newline after a comment, which shlex would skip together with the comment."""

    def readline(self, *args):
        line = super().readline(*args)
        if line.endswith("\n"):
            self.seek(self.tell() - 1)
        return line


def tokenize(command):
    lexer = shlex.shlex(CommandText(command), posix=True, punctuation_chars="();<>|&\n")
    lexer.whitespace = " \t\r"
    lexer.whitespace_split = True
    return list(lexer)


def is_separator(token):
    return SEPARATOR_RE.fullmatch(token) is not None


def git_command(tokens, i):
    """If tokens[i] starts a git command, return (subcommand, its args, the `-C` directories)."""
    if os.path.basename(tokens[i]) != "git":
        return None
    dirs = []
    i += 1
    while i < len(tokens) and tokens[i].startswith("-"):
        if tokens[i] == "-C" and i + 1 < len(tokens):
            dirs.append(tokens[i + 1])
        i += 2 if tokens[i] in GIT_GLOBAL_WITH_ARG else 1
    if i >= len(tokens) or is_separator(tokens[i]):
        return None
    end = i + 1
    while end < len(tokens) and not is_separator(tokens[end]):
        end += 1
    return tokens[i], tokens[i + 1:end], dirs


def change_dir(cwd, target):
    """The directory after `cd target`, or None if it is not known."""
    if cwd is None or target == "-" or re.search(r"[$`~*?]", target):
        return None
    return os.path.normpath(os.path.join(cwd, target))


def check_push(args):
    """Return a deny reason, or None if the push is allowed."""
    plain_force = lease = if_includes = False
    plus_specs = []
    i = 0
    while i < len(args):
        arg = args[i]
        if arg == "--":
            plus_specs += [a for a in args[i + 1:] if a.startswith("+")]
            break
        name = arg.split("=", 1)[0]
        if name == "--no-verify":
            return NO_VERIFY_REASON
        if name == "--force":
            plain_force = True
        elif name == "--force-with-lease":
            lease = True
        elif name == "--force-if-includes":
            if_includes = True
        elif arg.startswith("--"):
            if name in PUSH_WITH_ARG and "=" not in arg:
                i += 1
        elif arg.startswith("-") and len(arg) > 1:
            if "f" in arg[1:]:
                plain_force = True
            if arg.endswith("o"):
                i += 1
        elif arg.startswith("+"):
            plus_specs.append(arg)
        i += 1

    if plain_force:
        return f"Plain force push is not allowed; use `{SAFE_FORM}`."
    if plus_specs:
        return f"Forced refspec {plus_specs[0]} is not allowed; use `{SAFE_FORM}`."
    if lease and not if_includes:
        return (
            "--force-with-lease without --force-if-includes can discard remote commits "
            f"fetched but never reviewed; use `{SAFE_FORM}`."
        )
    return None


def check_commit(args):
    """Return a deny reason if the commit skips the hooks."""
    i = 0
    while i < len(args):
        arg = args[i]
        if arg == "--":
            break
        if arg == "--no-verify":
            return NO_VERIFY_REASON
        if arg.startswith("--"):
            if arg in COMMIT_WITH_ARG:
                i += 1
        elif arg.startswith("-"):
            for k, letter in enumerate(arg[1:], start=1):
                if letter == "n":
                    return NO_VERIFY_REASON
                if letter in COMMIT_SHORT_WITH_ARG:
                    if k == len(arg) - 1:
                        i += 1
                    break
                if letter in COMMIT_SHORT_WITH_OPTIONAL_ARG:
                    break
        i += 1
    return None


def check_add(args, cwd, project):
    """Return a deny reason if `git add` in `cwd` stages the root of the project as a whole."""
    if cwd is None or os.path.commonpath([project, cwd]) != project:
        return None
    everything = False
    paths = []
    for i, arg in enumerate(args):
        if arg == "--":
            paths += args[i + 1:]
            break
        if arg in ("--all", "--no-ignore-removal") or re.fullmatch(r"-[a-zA-Z]*A[a-zA-Z]*", arg):
            everything = True
        elif not arg.startswith("-"):
            paths.append(arg)
    # The directories with placeholders of the sandbox.
    whole = {project, os.path.join(project, ".claude")}
    for path in paths:
        if path in (":/", ":") or change_dir(cwd, path) in whole:
            return f"`git add {path}` {ADD_REASON}"
    if everything and not paths:
        return f"`git add -A` {ADD_REASON}"
    return None


def creates_release_branch(subcommand, args):
    if subcommand == "branch":
        names = args[:1]
    else:
        names = [b for a, b in zip(args, args[1:]) if a in CREATE_BRANCH]
        names += [a.split("=", 1)[1] for a in args if a.startswith(("--create=", "--force-create="))]
    return any(RELEASE_BRANCH_RE.fullmatch(name) for name in names)


def check_release_branch(project):
    """Return a deny reason if a review before the release is not recorded."""

    def git(*args):
        return subprocess.run(["git", "-C", project, *args], capture_output=True, text=True, check=False)

    try:
        with open(os.path.join(project, REVIEW_RECORD), encoding="utf-8") as f:
            record = json.load(f)
    except (OSError, ValueError):
        record = None
    if not isinstance(record, dict):
        record = {}
    tags = git("tag", "--list", "v*", "--sort=-version:refname").stdout.split()
    missing = []
    for half in ("code", "docs"):
        entry = record.get(half)
        commit = entry.get("commit") if isinstance(entry, dict) else None
        known = (
            isinstance(commit, str)
            and re.fullmatch(r"[0-9a-f]{7,40}", commit)
            and git("cat-file", "-e", commit + "^{commit}").returncode == 0
        )
        # A commit that is part of the last release was recorded for that release.
        if not known or (tags and git("merge-base", "--is-ancestor", commit, tags[0]).returncode == 0):
            missing.append(half)
    if not missing:
        return None
    commands = " and ".join(f"`/pre-release-review {half}`" for half in missing)
    return (
        f"The review before the release is not recorded in {REVIEW_RECORD} since {tags[0] if tags else 'the start'}: "
        f"{', '.join(missing)}. Stop the release and tell the user to run {commands}, each after `/clear`. "
        "Only the user can decide to skip one (see \"Record\" in the pre-release-review skill)."
    )


def check_command(command, cwd, project, depth=0):
    if depth > MAX_DEPTH:
        return None
    try:
        tokens = tokenize(strip_heredocs(command))
    except ValueError:
        return None  # unparseable: leave it to the normal permission flow
    outer = []  # the directories outside the open subshells
    for i, token in enumerate(tokens):
        reason = None
        if is_separator(token):
            for c in token:
                if c == "(":
                    outer.append(cwd)
                elif c == ")" and outer:
                    cwd = outer.pop()
        elif token == "cd" and (i == 0 or is_separator(tokens[i - 1])):
            has_target = i + 1 < len(tokens) and not is_separator(tokens[i + 1])
            cwd = change_dir(cwd, tokens[i + 1]) if has_target else None
        elif (git := git_command(tokens, i)) is not None:
            subcommand, args, dirs = git
            if subcommand == "push":
                reason = check_push(args)
            elif subcommand == "commit":
                reason = check_commit(args)
            elif subcommand in ("add", "switch", "checkout", "branch"):
                git_dir = cwd
                for d in dirs:
                    git_dir = change_dir(git_dir, d)
                if subcommand == "add":
                    reason = check_add(args, git_dir, project)
                elif (
                    git_dir is not None
                    and os.path.commonpath([project, git_dir]) == project
                    and creates_release_branch(subcommand, args)
                ):
                    reason = check_release_branch(project)
        elif i > 0 and (tokens[i - 1] == "eval" or re.fullmatch(r"-[a-z]*c", tokens[i - 1])):
            # `bash -c "git push ..."`, `eval '...'`
            reason = check_command(token, cwd, project, depth + 1)
        if reason:
            return reason
    return None


def main():
    data = json.load(sys.stdin)
    if data.get("tool_name") != "Bash":
        return
    command = data.get("tool_input", {}).get("command", "")
    if "git" not in command:
        return
    cwd = os.path.realpath(data.get("cwd") or ".")
    project = os.path.realpath(os.environ.get("CLAUDE_PROJECT_DIR") or cwd)
    reason = check_command(command, cwd, project)
    if reason:
        json.dump(
            {
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": reason,
                }
            },
            sys.stdout,
        )


if __name__ == "__main__":
    try:
        main()
    except Exception as e:  # fail open, but make the bug visible
        print(f"guard-git-push hook error: {e!r}", file=sys.stderr)
        sys.exit(1)
