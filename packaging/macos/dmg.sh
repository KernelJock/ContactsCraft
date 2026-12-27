#!/usr/bin/env bash
set -euo pipefail

# Notarize ContactsCraft.app (stapling the .app itself), create a signed UDZO .dmg,
# notarize the .dmg, and staple the .dmg ticket.
# Usage: ./packaging/macos/dmg.sh [--require-notarized] [version]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
REQUIRE_NOTARIZED="${REQUIRE_RELEASE_SIGNING:-0}"
VERSION=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --require-notarized)
      REQUIRE_NOTARIZED="1"
      shift
      ;;
    *)
      VERSION="$1"
      shift
      ;;
  esac
done

if [[ -z "${VERSION}" ]]; then
  VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n 1)"
  VERSION="${VERSION:-0.2.1}"
fi

OUT_DIR="${ROOT_DIR}/dist/macos"
APP_BUNDLE="${OUT_DIR}/ContactsCraft.app"
DMG_PATH="${OUT_DIR}/ContactsCraft-${VERSION}-macos.dmg"
STAGE_DIR="${OUT_DIR}/dmg-stage"
APP_ZIP="${OUT_DIR}/ContactsCraft-${VERSION}-notary.zip"

if [[ ! -d "${APP_BUNDLE}" ]]; then
  echo "ERROR: Missing ${APP_BUNDLE}; run packaging/macos/package.sh first." >&2
  exit 1
fi

SIGN_ID="${APPLE_SIGN_IDENTITY:-${CODESIGN_IDENTITY:-}}"
HAS_NOTARY_CREDS="0"
if [[ -n "${APPLE_ID:-}" && -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
  HAS_NOTARY_CREDS="1"
fi

if [[ "${REQUIRE_NOTARIZED}" == "1" ]]; then
  if [[ -z "${SIGN_ID}" || "${SIGN_ID}" == "-" || "${SIGN_ID}" != "Developer ID Application:"* ]]; then
    echo "ERROR: Release DMG requires a 'Developer ID Application:' APPLE_SIGN_IDENTITY." >&2
    exit 1
  fi
  if [[ "${HAS_NOTARY_CREDS}" != "1" ]]; then
    echo "ERROR: Release notarization requires APPLE_ID, APPLE_APP_SPECIFIC_PASSWORD, and APPLE_TEAM_ID." >&2
    exit 1
  fi
fi

submit_and_wait_notary() {
  local artifact="$1"
  local out_json="${OUT_DIR}/notary-result.json"
  rm -f "${out_json}"

  echo "==> Submitting ${artifact} to Apple notary service..."
  set +e
  xcrun notarytool submit "${artifact}" \
    --apple-id "${APPLE_ID}" \
    --password "${APPLE_APP_SPECIFIC_PASSWORD}" \
    --team-id "${APPLE_TEAM_ID}" \
    --wait \
    --output-format json > "${out_json}" 2>&1
  local rc=$?
  set -e

  cat "${out_json}"
  local submission_id
  submission_id="$(python3 -c 'import json,sys
try:
    data = json.load(open(sys.argv[1]))
    print(data.get("id", ""))
except Exception:
    pass
' "${out_json}" 2>/dev/null || true)"
  local status
  status="$(python3 -c 'import json,sys
try:
    data = json.load(open(sys.argv[1]))
    print(data.get("status", ""))
except Exception:
    pass
' "${out_json}" 2>/dev/null || true)"

  if [[ "${rc}" -ne 0 || "${status}" != "Accepted" ]]; then
    echo "ERROR: Notarization failed for ${artifact} (exit=${rc}, status=${status:-unknown})." >&2
    if [[ -n "${submission_id}" ]]; then
      echo "==> Fetching notarytool log for submission ${submission_id}..." >&2
      xcrun notarytool log "${submission_id}" \
        --apple-id "${APPLE_ID}" \
        --password "${APPLE_APP_SPECIFIC_PASSWORD}" \
        --team-id "${APPLE_TEAM_ID}" >&2 || true
    fi
    rm -f "${out_json}"
    exit 1
  fi
  rm -f "${out_json}"
}

if [[ "${HAS_NOTARY_CREDS}" == "1" ]]; then
  echo "==> Archiving ${APP_BUNDLE} for app notarization..."
  rm -f "${APP_ZIP}"
  ditto -c -k --keepParent "${APP_BUNDLE}" "${APP_ZIP}"
  submit_and_wait_notary "${APP_ZIP}"
  rm -f "${APP_ZIP}"

  echo "==> Stapling notarization ticket directly to ${APP_BUNDLE}..."
  xcrun stapler staple "${APP_BUNDLE}"
  xcrun stapler validate "${APP_BUNDLE}"
fi

echo "==> Creating ${DMG_PATH}..."
rm -rf "${STAGE_DIR}" "${DMG_PATH}"
mkdir -p "${STAGE_DIR}"
cp -R "${APP_BUNDLE}" "${STAGE_DIR}/"
ln -s /Applications "${STAGE_DIR}/Applications"

hdiutil create \
  -volname "ContactsCraft" \
  -srcfolder "${STAGE_DIR}" \
  -ov \
  -format UDZO \
  "${DMG_PATH}"

rm -rf "${STAGE_DIR}"

if [[ -n "${SIGN_ID}" && "${SIGN_ID}" != "-" ]]; then
  echo "==> Signing ${DMG_PATH}..."
  codesign --force --sign "${SIGN_ID}" --timestamp "${DMG_PATH}"
fi

if [[ "${HAS_NOTARY_CREDS}" == "1" ]]; then
  submit_and_wait_notary "${DMG_PATH}"
  echo "==> Stapling notarization ticket to ${DMG_PATH}..."
  xcrun stapler staple "${DMG_PATH}"
  xcrun stapler validate "${DMG_PATH}"
fi

echo "==> Created ${DMG_PATH}"
