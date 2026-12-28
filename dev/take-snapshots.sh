#!/usr/bin/env bash
set -euo pipefail

OUT_DIR="${1:-/tmp/cc-snapshots}"
DEMO_DIR="/tmp/cc-snapshot-demo"

cargo run -p contactscraft-engine --example seed_demo -- \
  --db "${DEMO_DIR}/hub.sqlite" \
  --backup-dir "${DEMO_DIR}/backups" \
  --reset

cargo run -p contactscraft --example ui_snapshots -- \
  --db "${DEMO_DIR}/hub.sqlite" \
  --backup-dir "${DEMO_DIR}/backups" \
  --out "${OUT_DIR}"

echo "Snapshots written to ${OUT_DIR}:"
ls -lh "${OUT_DIR}"/*.png
