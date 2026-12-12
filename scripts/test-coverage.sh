#!/usr/bin/env bash
# Run Rust and real CLI fixtures under the same LLVM instrumentation.
set -euo pipefail
cd "$(dirname "$0")/.."
export MAGIC_NO_INSTALL_ANALYTICS=1
export MAGICMTN_TEST_MIGRATIONS="$PWD/local/migrations"
python="${COVERAGE_PYTHON:-python3}"
# Fail before the expensive build if streaming tests would be silently skipped.
"$python" -c 'from websockets.sync.server import serve'
for dependency in fish caddy openssl; do
  command -v "$dependency" >/dev/null
done
cargo llvm-cov --workspace --features magicmtn-local/postgres-tests,magicmtn-local/passkeys --locked --no-report -- --test-threads=1
(
  # show-env uses the directory directly; llvm-cov uses this subdirectory itself.
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}/llvm-cov-target"
  eval "$(cargo llvm-cov show-env --sh)"
  cargo build --locked -p magicmtn-cli --features development-server
  cargo test --locked -p magicmtn-cli --features development-server --test sandbox_scp --test sandbox_subscription -- --test-threads=1
  MAGICMTN_TEST_MAGIC="$CARGO_TARGET_DIR/debug/magic" "$python" -m unittest discover -s cli/tests -p 'test_*.py' -v
)
cargo llvm-cov report --lcov --output-path "${COVERAGE_OUTPUT:-target/lcov.info}"
