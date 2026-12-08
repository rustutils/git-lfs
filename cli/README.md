# git-lfs

Large file storage for git, implemented in Rust.

A from-scratch Rust port of [Git LFS][upstream]. The goal is feature parity
with the upstream Go binary at the CLI and protocol level, with better help
output and a clean split into libraries.

## Status

Not at 1.0 yet, but usable day to day. All of upstream's tests pass except
one that checks the help output (see the [scoreboard]). For production use,
upstream Git LFS is still the safer choice.

The main gap is NTLM and Negotiate authentication.

## Installing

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

**Cargo** (any platform with a Rust toolchain):

    cargo install git-lfs

Installing with Cargo doesn't install the man pages. The other methods do.

After installing, run `git lfs install` once per machine to register the Git
LFS filters in your global Git config.

[upstream]: https://github.com/git-lfs/git-lfs
[scoreboard]: https://gitlab.com/rustutils/git-lfs-rs/-/blob/master/tests/SCOREBOARD.md
