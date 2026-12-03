#!/usr/bin/env bash
# Runs all tests of the workspace of the current folder with cargo-nextest: every test in its own
# process, all in parallel, slow ones named (.config/nextest.toml). Extra arguments go to
# nextest, e.g. a filter:  tools/test.sh -p basics-rng shuffle
# Install once: cargo install cargo-nextest --locked
set -uo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
if ! cargo nextest --version > /dev/null 2>&1; then
  echo "cargo-nextest missing: cargo install cargo-nextest --locked"
  exit 1
fi
if [ $# -eq 0 ]; then
  set -- --workspace
fi
cargo nextest run --cargo-quiet "$@"
