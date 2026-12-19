#!/usr/bin/env bash
set -euo pipefail

# Pre-release UI parity self-check wrapper for Zed+ (wraps ../tools/ui_parity/).
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PARITY_DIR="${SCRIPT_DIR}/../../tools/ui_parity"

if [[ ! -d "$PARITY_DIR" ]]; then
  echo "ui_parity tooling not found at: $PARITY_DIR" >&2
  exit 1
fi

echo "==> Running Git graph layout parity unit tests..."
cargo test --manifest-path "${SCRIPT_DIR}/../Cargo.toml" -p git_ui --lib graph_layout

echo "==> Checking ui_parity Python scripts syntax..."
python3 -m py_compile \
  "${PARITY_DIR}/capture_and_diff.py" \
  "${PARITY_DIR}/extract_vscode_tokens.py"

echo "==> ui_parity pre-release checks passed."
echo "    For full screenshot visual diff, run:"
echo "      bash ${PARITY_DIR}/create_parity_fixture.sh && python3 ${PARITY_DIR}/capture_and_diff.py"
