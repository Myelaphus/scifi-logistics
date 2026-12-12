#!/usr/bin/env bash
set -euo pipefail

echo "==> Checking formatting..."
cargo fmt --all -- --check

echo "==> Running clippy across workspace..."
cargo clippy --workspace --all-targets -- -D warnings

echo "==> Running workspace tests..."
cargo test --workspace
