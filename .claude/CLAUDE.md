- Comments, commit messages and documents (`README.md`, files under `doc/`, etc.) should be written in English.
  Localized versions of documents (e.g. `README.ja.md`) should be written in their respective languages.
- Keep the information needed to use or maintain the project in the repository, not only in local files or memory:
  user documentation under `doc/`, developer documentation (observed behavior of KiCad / ngspice, how to reproduce it,
  design reasons a maintainer needs) under `doc/dev/`, listed in `CONTRIBUTING.md`.
  Progress and history belong to `CHANGELOG.md` and git, not `doc/`.
- If something should be installed to the machine, write it to devcontainer.
- Claude should leave a sign as a co-author, but not on the other places.
- `main` is protected on GitHub (pull request required). Never commit directly to `main`; create a topic branch first.
- Do not settle for a caveat in the documentation where a mistake can be detected: prefer a compile error,
  then a run-time error, then a warning (see "Report mistakes, do not just document them" in `CONTRIBUTING.md`).
- Let users give names (pins, nets, parts, parameters) as types before strings (see "Names are types before they are
  strings" in `CONTRIBUTING.md`).
