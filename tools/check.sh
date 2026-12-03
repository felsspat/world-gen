#!/usr/bin/env bash
# Full check of world-gen: formatting, clippy, all tests. Ends with "ALL OK" or "FAILED: …".
source "$(dirname "$0")/../../rust-basics/tools/lib-check.sh"
check_begin
check_fmt
check_clippy
check_tests
check_end
