#!/usr/bin/env bash
set -euo pipefail

DEMO_DIR="${CC_DEMO_DIR:-/tmp/cc-demo}"
DB_PATH="${DEMO_DIR}/hub.sqlite"
BACKUP_DIR="${DEMO_DIR}/backups"
WITH_CARDDAV=0

for arg in "$@"; do
  case "${arg}" in
    --with-carddav) WITH_CARDDAV=1 ;;
  esac
done

# Auto-detect if local CardDAV dev server is already running on 127.0.0.1:5232.
if [ "${WITH_CARDDAV}" -eq 0 ] && curl -fsS -u demo:demo -X PROPFIND -H "Depth: 0" "http://127.0.0.1:5232/demo/" >/dev/null 2>&1; then
  echo "Detected local CardDAV dev server at http://127.0.0.1:5232 — wiring account automatically."
  WITH_CARDDAV=1
fi

SEED_ARGS=(--db "${DB_PATH}" --backup-dir "${BACKUP_DIR}" --reset)
if [ "${WITH_CARDDAV}" -eq 1 ]; then
  SEED_ARGS+=(--with-carddav)
  export CONTACTSCRAFT_CARDDAV_BASE_URL="${CONTACTSCRAFT_CARDDAV_BASE_URL:-http://127.0.0.1:5232}"
fi

cargo run -p contactscraft-engine --example seed_demo -- "${SEED_ARGS[@]}"

echo "Launching ContactsCraft demo workspace at ${DEMO_DIR}..."
exec cargo run -p contactscraft -- \
  --db "${DB_PATH}" \
  --backup-dir "${BACKUP_DIR}" \
  --no-keychain
