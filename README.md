# Git Large File Storage

Git LFS lets you keep large files in a Git repository without making every
clone carry every version of them. Git stores a small pointer file in place of
each large file, with the file's hash and size, and the content goes to a
separate LFS server. A filter swaps the pointer for the real file on checkout,
so the working tree looks as if the files were in Git, while clones and fetches
stay fast.

Git LFS was created at GitHub, announced in 2015, and is written in Go. The
original implementation lives at [git-lfs/git-lfs][upstream], along with the
specification, and is the reference. This repository is a compatible
implementation in Rust, called git-lfs-rs where the two need telling apart.

## Compatibility

git-lfs-rs targets [Git LFS v3.8.1][v3.8.1]. Its specifications and shell tests
are included here, and all of the tests pass except one that checks the help
output (see the [scoreboard](tests/SCOREBOARD.md)). The differences you are
most likely to notice:

- git-lfs-rs requires Git 2.34 or later. Upstream works with Git 2.0 or later.
- The help output is different, and more detailed.
- Errors say what was being done when they failed, such as which file or Git
  command, and suggest a fix where there is one.
- Progress lines go to stderr, as Git's own do, not to stdout.
- `git lfs env` hides passwords in endpoint URLs.
- NTLM and Negotiate authentication aren't supported.

[NOTES.md](NOTES.md#deliberate-differences-from-upstream) lists every
deliberate difference, and why.

## Why

A Rust codebase split into libraries makes new functionality easier to add.
Where git-lfs-rs takes a different approach:

- Better help output.
- A large, fast test suite. Upstream's shell tests are ported to Rust and run
  in parallel with `cargo test`, which makes changing the code quicker and
  safer.

Planned:

- Translations into the languages Git supports.
- An extension that uses content-defined chunking, so that changing part of a
  large file uploads only the changed part.
- Library crates that use gitoxide, so they don't need the `git` binary.

## Installing

> [!WARNING]
> git-lfs-rs is not at 1.0 yet. Expect rough edges, and keep upstream Git
> LFS at hand for anything important.

Packages are published at [pkg.rustutils.com][pkg] and in a Homebrew tap. The
package is called `git-lfs-rs`, and installs the `git-lfs` command. It needs
Git 2.34 or later.

**Homebrew** (Linux and macOS):

    brew tap rustutils/tap
    brew install rustutils/tap/git-lfs

**APT** (Debian and Ubuntu):

    sudo install -d -m 0755 /etc/apt/keyrings
    sudo curl -fsSLo /etc/apt/keyrings/rustutils.asc https://pkg.rustutils.com/rustutils.asc
    echo "deb [signed-by=/etc/apt/keyrings/rustutils.asc] https://pkg.rustutils.com/apt stable main" \
      | sudo tee /etc/apt/sources.list.d/rustutils.list
    sudo apt update
    sudo apt install git-lfs-rs

**RPM** (Fedora, RHEL and openSUSE):

    sudo curl -fsSLo /etc/yum.repos.d/rustutils.repo https://pkg.rustutils.com/rpm/rustutils.repo
    sudo dnf install git-lfs-rs

**Binaries** (Linux, macOS and Windows): each [release][releases] has
archives with the binary and the man pages. The Linux binaries are static, so
they run on any distribution. To install the latest into `~/.local`:

    curl -fsSL https://gitlab.com/rustutils/git-lfs/-/releases/permalink/latest/downloads/git-lfs-x86_64-linux.tar.zst \
      | tar --zstd -x --strip-components=1 -C ~/.local

To check a download, get `SHA256SUMS` and `SHA256SUMS.asc` from the same
release, and the [signing key][key]. Then, in the directory with the files:

    gpg --import rustutils.asc
    gpg --verify SHA256SUMS.asc SHA256SUMS
    sha256sum --check --ignore-missing SHA256SUMS

**Cargo** (any platform with a Rust toolchain):

    cargo install git-lfs

Installing with Cargo is not recommended, because it will not come with the man
pages.

After installing, run `git lfs install` once per machine to register the
filters in your global Git config. See [docs/install.md](docs/install.md) for
more details.

## Building and testing

Build with Cargo:

    cargo build --release

Run the tests with Cargo, or with [cargo-nextest][nextest]:

    cargo test --workspace
    cargo nextest run --workspace

The repository also includes upstream's shell tests, which run the binary
against a test Git and LFS server. They need Go, `prove`, and Perl (see the
[tests README](tests/README.md)). This runs them all and prints a summary per
suite:

    cargo xtask test

## License

MIT, with attribution to the upstream Git LFS contributors. See
[LICENSE.md](LICENSE.md).

[upstream]: https://github.com/git-lfs/git-lfs
[v3.8.1]: https://github.com/git-lfs/git-lfs/tree/v3.8.1
[pkg]: https://pkg.rustutils.com
[key]: https://pkg.rustutils.com/rustutils.asc
[releases]: https://gitlab.com/rustutils/git-lfs/-/releases
[nextest]: https://nexte.st
