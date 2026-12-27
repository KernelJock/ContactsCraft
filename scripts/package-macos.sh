#!/usr/bin/env bash
set -euo pipefail

# Local developer convenience wrapper for building ContactsCraft.app.
# Release builds in CI call packaging/macos/package.sh, dmg.sh, and verify.sh directly.
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec "${ROOT_DIR}/packaging/macos/package.sh" "$@"
