#!/bin/sh
# Runs the end-to-end suite: the real app against real extension files.
# One app at a time, since each registers the global shortcut and a menu bar item.
set -eu
cd "$(dirname "$0")/../app"
cargo test --test e2e -- --test-threads=1 "$@"
