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

# Check formatting, tests, docs and clippy, as the pre-commit hook does.
pre-commit:
    scripts/pre-commit.sh

# Install the pre-commit hook, as a copy of scripts/pre-commit.sh.
install-hooks:
    #!/usr/bin/env bash
    set -euo pipefail
    hook="$(git rev-parse --git-path hooks)/pre-commit"
    install -m 0755 scripts/pre-commit.sh "$hook"
    echo "Installed $hook"

branding:
    typst compile docs/branding/logo.typ docs/branding/logo.svg
    typst compile docs/branding/logo.typ docs/branding/logo.png --ppi 300
    typst compile docs/branding/banner.typ docs/branding/banner-dark.svg  --input theme=dark
    typst compile docs/branding/banner.typ docs/branding/banner-dark.png  --input theme=dark  --ppi 300
    typst compile docs/branding/banner.typ docs/branding/banner-light.svg --input theme=light
    typst compile docs/branding/banner.typ docs/branding/banner-light.png --input theme=light --ppi 300
