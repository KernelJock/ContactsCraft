#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_DIR="${CARDDAV_DATA_DIR:-/tmp/cc-carddav-data}"
mkdir -p "${DATA_DIR}/collections"

CONF_FILE="${DATA_DIR}/radicale.conf"
cat > "${CONF_FILE}" <<EOF
[server]
hosts = 127.0.0.1:5232

[auth]
type = htpasswd
htpasswd_filename = ${SCRIPT_DIR}/users
htpasswd_encryption = plain

[rights]
type = owner_only

[storage]
filesystem_folder = ${DATA_DIR}/collections
EOF

echo "Starting local Radicale CardDAV server on http://127.0.0.1:5232 (demo / demo)..."
exec uvx radicale --config "${CONF_FILE}"
