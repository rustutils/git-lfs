# git-lfs (Rust port)

A from-scratch Rust port of [Git LFS](https://github.com/git-lfs/git-lfs). The
goal is parity with the upstream Go binary at the CLI and protocol level, with
better help output and a clean split into library crates.

Most of upstream's CLI is implemented. `NOTES.md` has the known gaps, open
questions, and the path to 1.0.

## Layout

- `docs/`: protocol and format specs vendored from upstream. These are the
  contract we match. Link to them rather than paraphrasing them elsewhere.
- `cli/tests/cli/`: the CLI tests, which drive the binary as Git does. They
  started as ports of upstream's shell tests and are the reference for its
  behavior.
- `tests/`: upstream's shell tests, vendored, for an occasional full run.
- One top-level directory per crate, with short names (`cli/`, `pointer/`,
  ...). Package names use the `git-lfs-` prefix.
- `NOTES.md`: deferred work and open questions. Code comments that say "see
  NOTES.md" point here, so keep each entry under the crate or command it's
  about.

## Architecture

| Dir         | Package            | Purpose                                                  | Depends on                    |
| ----------- | ------------------ | -------------------------------------------------------- | ----------------------------- |
| `pointer/`  | `git-lfs-pointer`  | Pointer file parsing and encoding (`docs/spec.md`)       |                               |
| `store/`    | `git-lfs-store`    | Local object store under `.git/lfs/objects/`             | pointer                       |
| `git/`      | `git-lfs-git`      | Git config, attributes, refs, scanners, packet lines     | pointer, creds                |
| `creds/`    | `git-lfs-creds`    | Credential helpers                                       |                               |
| `api/`      | `git-lfs-api`      | Batch and locking HTTP client (`docs/api/`)              | creds                         |
| `transfer/` | `git-lfs-transfer` | Transfer queue, HTTPS and pure-SSH adapters              | api, creds, git, store, pointer |
| `filter/`   | `git-lfs-filter`   | Clean and smudge filters, filter-process                 | pointer, store, git           |
| `cli/`      | `git-lfs` (binary) | The CLI, wiring the crates together                      | all of the above              |

Three more workspace members aren't published: `xtask/` (doc generation and
`cargo xtask test`), `tests/cmd/` (test helpers written in Rust), and
`tests/server/` (the Git and LFS server the tests run against, as a library
and as the `lfstest-gitserver` binary).

If something doesn't clearly fit one of these crates, raise it before adding a
new one.

### Decisions

- **Shell out to `git`.** Don't use gix or git2 for Git operations (refs,
  rev-list, cat-file). Upstream shells out too, and the shell tests are written
  against that behavior. Using gix crates to parse file formats, like
  gix-attributes and gix-glob, is fine.
- **Rust 2024 edition.** The minimum Rust version is `rust-version` in the
  root `Cargo.toml`, and CI checks that it still builds. Raise it when you
  need a newer feature, and note it in `CHANGELOG.md`.
- **tokio and reqwest with rustls.** Code is synchronous where disk I/O
  dominates (`pointer`, `store`, `git`, `filter`) and async for HTTP (`api`,
  `transfer`). Async code calls into `store` through `spawn_blocking`.
- **Libraries log, the CLI prints.** The library crates call
  `log::trace!` for trace lines and `log::warn!` or `log::error!` for
  messages to the user. They never print or read `GIT_TRACE`. The CLI
  reads the trace variables once, with `git_lfs_git::trace`, and installs
  the logger that prints to stderr (`cli/src/trace_log.rs`).
- **Workspace dependencies.** Any dependency used by two or more crates has its
  version in the root `[workspace.dependencies]`. Internal crates always go
  through it too, as `git-lfs-foo = { workspace = true }`, never as a path
  dependency. `cargo deny check` checks their advisories, licenses and
  sources against `deny.toml`, as CI does.

### Errors

A failed command prints the error's message, then one `  -> ` line per
layer of its source chain, then a `hint:` if one applies. The renderer and
the hints are in `cli/src/error.rs`. For that to read well:

- **Each layer says one thing.** The outer layers say what failed ("can't
  open object <oid>"). A file error says what was being done to which path
  ("opening file at <path>"). The `io::Error` says why.
- **The headline is the intent.** How it was done, such as the Git command
  that was run, is a layer below ("can't read the tree of "main"", then
  "running git ls-tree ...").
- **A message leaves out its source.** The wrapped error is a `#[source]`
  field, not `{0}` in the message. `#[error(transparent)]` is fine for a
  pure pass-through.
- **No string errors.** Each failure is a variant with typed fields, such
  as the OID or path. Upstream's wording stays where it exists, as the
  headline.
- **Filesystem errors go through a `FileError`**, which holds the action,
  the path and the `io::Error`. Each crate that touches files has its own.
- **Hints live in the CLI**, as `impl Hint` for the library and CLI error
  types. A type with hints is added to the list in `error::hint`, since
  Rust can't look a trait up on a `dyn Error`. A type with a transparent
  variant passes the wrapped error's hint on.
- **The command adds context** with `with_context`, where only it knows
  what it was doing, such as which file it was cleaning.

### Behavior worth knowing

- `clean`, `smudge`, `filter-process`, `fsck`, `track`, `untrack`, and
  `migrate import` install the Git hooks as a side effect, like upstream.

## Working in this repo

- **Upstream is the reference for behavior.** When the docs are ambiguous, read
  upstream's Go code (`commands/command_*.go` for the CLI) rather than
  guessing. For protocols, prefer the specs in `docs/`.
- **Match behavior, not structure.** Write idiomatic Rust, not translated Go.
- **Keep the CLI compatible.** The tests rely on upstream's flags, output,
  and exit codes. Help text can differ.
- **The CLI tests** in `cli/tests/cli/` are the reference. They run with
  `cargo test -p git-lfs --test cli`, one module per upstream shell suite,
  and every upstream shell test has one there with its name, checking the
  same things, with the setup from `harness.rs`. The exception is a
  Windows-only test in `t-path`. A behavior change or fix
  gets a test there, which must fail when the behavior breaks.
  `LFSTEST_GIT_LFS=<path>` runs them against another `git-lfs`, such as
  one built from upstream's checkout, to check the tests themselves.
  The pure SSH tests use our own `git-lfs-transfer` from `tests/cmd`.
  `LFSTEST_GIT_LFS_TRANSFER=<path>` swaps in another, such as scutiger's
  in `tests/scutiger/bin`, to check the tests and our helper against it.
- **The shell tests** are slow, and CI doesn't run them. Run them now and
  then, such as before a release: `cargo xtask test` runs them all and
  prints a summary, and `cd tests && make ./t-version.sh` runs one suite.
  `tests/SCOREBOARD.md` has the last full run.

## Writing

- Write tersely, for the intended reader. Add information only when that reader
  needs it.
- Avoid em dashes, semicolons between clauses, `/` meaning "or", and `+`
  meaning "and".
- Use code formatting only for things the reader types or matches exactly.
  Write concepts in prose.
- Wrap prose at 80 columns.
- A crate's `README.md` is for someone on crates.io deciding whether the crate
  solves their problem. Its `lib.rs` docs are for someone using or reading the
  code: an entry point to the main types and how they fit together. Don't
  list the modules there: rustdoc already shows each one with its summary.
- `CHANGELOG.md` is for users of the CLI: what changed for them, and which
  settings control it. No crate internals or test counts.
- Commit messages are one plain line, with no prefix like `docs:` and no
  Markdown. Add prose paragraphs only when more context is needed.
