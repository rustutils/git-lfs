# List recipes when run without arguments.
default:
    @just --list

# Run the Rust test suite (unit and integration tests).
test:
    cargo test

# Run the upstream test suite. Pass arg for individual test.
testsuite TEST="test":
    cd tests && make ./{{ TEST }}

# Run the upstream test suite and print a clean per-suite summary.
# Pass suite names (e.g. `pull push`) to limit the run; otherwise runs
# every `t-*.sh`. `--failures` lists per-test failures under each suite.
testsuite-summary *ARGS:
    cargo xtask test {{ ARGS }}

# Build the release binary at target/release/git-lfs.
build:
    cargo build --release

# Generate man pages and markdown docs for the git-lfs CLI.
gen:
    cargo xtask gen-man
    cargo xtask gen-md

# Build the release files (archives, .deb, .rpm) into target/dist/.
package:
    scripts/package.sh all

# Build the release files for one target, such as x86_64-apple-darwin.
package-target TARGET:
    scripts/package.sh target {{ TARGET }}

# Remove cargo build artifacts and shell-test scratch state.
clean:
    cargo clean
    cd tests && make clean

# Run tests and error on warnings
check:
    cargo fmt --check
    cargo test
    RUSTDOCFLAGS="-Dwarnings" cargo doc --no-deps
    cargo clippy -- -Dwarnings

# Pre-commit hook that checks formatting, tests, docs and clippy.
# When invoked from a git pre-commit hook, git sets GIT_DIR /
# GIT_WORK_TREE / GIT_INDEX_FILE to the outer repo. Subprocess `git`
# invocations (including those spawned from our unit tests) then
# silently operate on the outer repo instead of their per-test
# tempdir, breaking 30+ tests. We unset these here so the recipe
# behaves identically whether you run `just pre-commit` from a hook
# or interactively.
pre-commit:
    @echo -e "\033[1;32mChecking\033[0m cargo fmt"
    @out=$(env -u GIT_DIR -u GIT_WORK_TREE -u GIT_INDEX_FILE cargo fmt --check 2>&1) || { printf '%s\n' "$out" >&2; exit 1; }
    @echo -e "\033[1;32mChecking\033[0m cargo test"
    @out=$(env -u GIT_DIR -u GIT_WORK_TREE -u GIT_INDEX_FILE cargo test --quiet 2>&1) || { printf '%s\n' "$out" >&2; exit 1; }
    @echo -e "\033[1;32mChecking\033[0m cargo doc"
    @out=$(env -u GIT_DIR -u GIT_WORK_TREE -u GIT_INDEX_FILE RUSTDOCFLAGS="-Dwarnings" cargo doc --quiet --no-deps 2>&1) || { printf '%s\n' "$out" >&2; exit 1; }
    @echo -e "\033[1;32mChecking\033[0m cargo clippy"
    @out=$(env -u GIT_DIR -u GIT_WORK_TREE -u GIT_INDEX_FILE cargo clippy --quiet -- -Dwarnings 2>&1) || { printf '%s\n' "$out" >&2; exit 1; }

# Install the git pre-commit hook.
install-hooks:
    #!/usr/bin/env bash
    set -euo pipefail
    hook="$(git rev-parse --git-path hooks)/pre-commit"
    printf '#!/bin/sh\nexec just pre-commit\n' > "$hook"
    chmod +x "$hook"
    echo "Installed $hook"

branding:
    typst compile docs/branding/logo.typ docs/branding/logo.svg
    typst compile docs/branding/logo.typ docs/branding/logo.png --ppi 300
    typst compile docs/branding/banner.typ docs/branding/banner-dark.svg  --input theme=dark
    typst compile docs/branding/banner.typ docs/branding/banner-dark.png  --input theme=dark  --ppi 300
    typst compile docs/branding/banner.typ docs/branding/banner-light.svg --input theme=light
    typst compile docs/branding/banner.typ docs/branding/banner-light.png --input theme=light --ppi 300
