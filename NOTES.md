# Notes

Known gaps, deferred work, and open questions, for maintainers. What has
shipped is in `CHANGELOG.md`, and per-suite test results are in
`tests/SCOREBOARD.md`.

## Path to 1.0

1.0 means full parity with upstream Git LFS:

- All of upstream's shell tests pass. Done, except `t-usage`, which checks
  upstream's usage line and stays failing on purpose.
- Complete documentation, `--help` output, and man pages.
- Binary releases for Linux, macOS, and Windows (done since 0.5).
- An audit of our own code's style and design.
- A comparison against upstream, to find differences the tests don't catch.

Open question: should the library crates keep sharing the binary's version
number, and how stable does their API need to be? Decide before 1.0.

## Upstream

Upstream's Go code (<https://github.com/git-lfs/git-lfs>) is the reference
when the docs are ambiguous. Useful places to look:

- `commands/`: one file per command.
- `lfs/`: pointers, filters, and the scanner.
- `tq/`: the transfer queue and adapters.
- `lfsapi/` and `lfshttp/`: the batch API client and HTTP handling.
- `creds/`: credential helpers.
- `ssh/`: `git-lfs-authenticate` and the pure-SSH protocol.
- `git/`: config, refs, attributes, and the filter protocol.

### What we vendored

- `docs/api/`, `docs/spec.md`, `docs/custom-transfers.md`,
  `docs/extensions.md`: the protocol and format specs.
- `docs/proposals/ssh_adapter.md`: the pure-SSH protocol. Upstream still
  calls it a proposal, but it's the only spec for the protocol that upstream
  and scutiger implement. The rest of `docs/proposals/` is historical, so we
  left it out.
- `tests/`: the shell tests, their fixtures, and the Go helpers they use.

We left out upstream's how-to guides and man pages, since we write our own.

The vendored files come from upstream's `v3.8.1` (`a662a6db`). To update,
diff upstream's `docs/` and `t/` between `v3.8.1` and the new release, and
bring over what changed. The JSON schemas in `docs/api/schemas/` are
symlinks upstream, into `tq/schemas/` and `locking/schemas/`.

Local changes to the vendored tests, which an update must keep:

- `tests/testenv.sh`: paths under `tests/` instead of `t/`, `export
  GIT_TERMINAL_PROMPT`, and `sha256sum` on Linux when `shasum` is missing.
- `tests/testhelpers.sh`: `setup_pure_ssh` uses `tests/scutiger/bin`.
- `tests/t-fetch.sh`, "fetch --json with remote and branches": the b-a
  fallback compares `fetch.json`, not `fetch-dry-run.json`. Upstream's
  version checks the wrong file. Not yet reported.
- `tests/cmd/lfstest-getlimit.go`: defines two constants itself instead of
  importing upstream's internal packages.
- `tests/cmd/`: `lfstest-customadapter`, `lfstest-standalonecustomadapter`,
  and `lfstest-testutils` are ported to Rust. `lfstest-gitserver` is ported
  too, as the `tests/server/` crate. Its server certificate is a leaf issued
  by a CA, not a self-signed CA like upstream's, because rustls rejects a
  CA as a server certificate.

## Known gaps

- **NTLM and Negotiate authentication**, and acting on `LFS-Authenticate`
  access modes. Wait for someone who needs it.

Tests that won't pass:

- `t-usage` expects upstream's usage line. Our help output comes from
  clap, so this test stays failing on purpose.

## Known bugs

Found during the docs review and the v3.8.1 test update, not fixed yet.
Where an upstream test fails because of a bug, the entry names it.
"Confirmed" means reproduced with a test or the built binary. The others
come from reading the code.

### Minor differences from upstream

- Exit codes: an error without a case of its own prints with a `git-lfs:`
  prefix and exits 1, where upstream mostly exits 2. A command line that
  can't be parsed exits 127 like upstream, but also where upstream accepts
  it, as in `git lfs migrate` without a command and `git lfs lock` without
  a path, which exit 0 there.
- URL-scoped settings, `lfs.<url>.*` and `http.<url>.*`, apply when the
  key's URL is a plain prefix of the request's, with or without the
  request's username. Upstream also matches `*` in host names and default
  ports.
- `git lfs migrate` leaves out what the remote-tracking refs have, after
  fetching them. Upstream asks each remote for its branches and tags, so
  it also leaves out what only a tag on the remote has. The `migrate:`
  progress lines aren't printed.
- `git lfs track` doesn't print `Tracking "<pattern>"` for a pattern it
  then refuses as forbidden. Upstream prints it first.

## Deliberate differences from upstream

- **`git lfs migrate import --no-rewrite` keeps other staged changes
  staged.** Upstream leaves them out of the new commit too, but then
  discards them, along with new files that were staged.
- **`git lfs migrate` keeps the bytes of the `.gitattributes` lines that
  stay**, and ends the lines it adds the way the file's lines end.
  Upstream rewrites the file with LF endings and a final newline, and
  drops a line that repeats an earlier one.
- **Objects in a Git alternate are pushed**, with a branch and with `git
  lfs push --object-id`. Upstream reports them as missing, although it
  reads them from there for a checkout.
- **A `.lfsconfig` that can't be parsed is left out**, with the error, and
  Git's own config still applies. Upstream then reads no config at all, so
  a setting like `lfs.url` in `.git/config` is lost too.
- **`git lfs env` hides passwords in endpoint URLs.** Upstream prints
  them, and the output of `git lfs env` is often pasted into bug reports.
- **Progress goes to stderr**, as Git's own does: the `Downloading`,
  `Checking out` and `Uploading LFS objects` lines of `fetch`, `pull`,
  `checkout`, `prune` and `push`. Upstream writes them to stdout. That
  keeps stdout for output a script reads.
- **An `http.sslCAInfo` file that can't be read fails the request**, as
  in Git. Upstream ignores the setting then, and checks the server
  against the system's CAs. A client certificate or key that can't be
  used fails the request in both.
- **`git lfs fsck` skips the objects that `lfs.fetchinclude` leaves out**,
  as well as those that `lfs.fetchexclude` names. Upstream only applies
  `lfs.fetchexclude`, so with `lfs.fetchinclude` set it reports every
  object that was never fetched as missing.
- **The `lfs.<url>.locksverify` key that a push suggests or writes has no
  username or password.** Upstream uses the endpoint URL as it is, so a
  password in it is printed and written to the config a second time.
- **Batch requests answered with 408 or 5xx are retried** with backoff,
  like object transfers. Upstream only retries a 429 and fails at once on a
  5xx from the batch API, although it retries a 5xx from storage. A 502 or
  503 from a proxy is often gone in seconds.
- **`lfs.locksverify` accepts `yes` and `on`.** Upstream reads it with Go's
  `strconv.ParseBool`, which treats them as false, unlike its other
  booleans.
- **SSH URLs with an IPv6 address work**, such as `ssh://git@[::1]:22/repo`
  and `git@[::1]:repo`, and so does `ssh://host:/repo`. Hosts are read as
  Git reads them. Upstream gives these URLs no endpoint, though Git clones
  from them. The `SSH=` line of `git lfs env` shows the address in square
  brackets.
- **netrc entries match an IPv6 host without its brackets**, with or
  without a port: `machine ::1` for `http://[::1]/` and
  `http://[::1]:8080/`. Upstream only removes the brackets when the URL
  has a port.
- **The `User-Agent` is `git-lfs-rs/<version>`**, not upstream's
  `git-lfs/<version>`, so a server can tell the two clients apart. A
  server that only accepts `git-lfs/` needs fixing on its side. Until it
  is, `lfs.useragent` or `GIT_LFS_USER_AGENT` sets the header. Upstream
  has no such setting.
- **`git lfs track` creates `.gitattributes` with the mode of any new
  file**, 0644 with the usual umask. Upstream asks for 0660, which gives
  0640.
- **`git lfs prune` stops when it can't read an index**, of the main
  worktree or a linked one. Upstream carries on as if nothing were staged
  and deletes the objects of staged files.

## Deferred improvements

- **Batched smudge downloads.** Supporting the filter protocol's `delay`
  capability would let checkout download many objects in one batch instead
  of one at a time.
- **Faster hooks.** The post-checkout, post-commit, and post-merge hooks
  walk the whole index to set lockable files read-only. Upstream only looks
  at changed paths.
- **Crash logs.** `git lfs logs` reads and manages logs, but no command
  writes one when it fails.
- **Retries.** No jitter in the backoff, and every HTTP error except decode
  errors is retried.
- **Cancellation.** There's no way to cancel a batch in flight other than
  dropping it.
- **Non-UTF-8 paths in credential queries.** `Query.path` is a `String`, so
  invalid UTF-8 is replaced. Upstream passes the bytes through.
- **Testing.** Port the shell tests to `cargo test`, so they don't need Go
  or `make`. Add an end-to-end test that runs a real `git push` through the
  pre-push hook.
