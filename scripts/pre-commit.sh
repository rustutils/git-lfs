#!/usr/bin/env bash
#
# Checks formatting, tests, docs and clippy, and prints a command's output
# only when it fails. `just install-hooks` copies this file to the Git
# pre-commit hook, so run that again after changing it.

set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

# A hook runs with GIT_DIR, and sometimes GIT_WORK_TREE and GIT_INDEX_FILE,
# set to this repository. The tests run git in their own temporary
# repositories, and with these set, that git would work on this one instead.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE

check() {
    local name=$1
    shift
    printf '\033[1;32mChecking\033[0m %s\n' "$name"
    local out
    if ! out=$("$@" 2>&1); then
        printf '%s\n' "$out" >&2
        exit 1
    fi
}

check "cargo fmt" cargo fmt --check
check "cargo test" cargo test --quiet
check "cargo doc" env RUSTDOCFLAGS=-Dwarnings cargo doc --quiet --no-deps
check "cargo clippy" cargo clippy --quiet -- -Dwarnings
