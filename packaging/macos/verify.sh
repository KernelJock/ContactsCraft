#!/usr/bin/env bash
set -euo pipefail

# Verify macOS .app bundle structure, signature, Hardened Runtime, notarization tickets,
# and Gatekeeper acceptance.
# Usage: ./packaging/macos/verify.sh [--require-notarized] [version]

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
PLIST="${APP_BUNDLE}/Contents/Info.plist"

if [[ ! -d "${APP_BUNDLE}" ]]; then
  echo "ERROR: Missing bundle: ${APP_BUNDLE}" >&2
  exit 1
fi

for required_path in \
  "${PLIST}" \
  "${APP_BUNDLE}/Contents/MacOS/contactscraft" \
  "${APP_BUNDLE}/Contents/MacOS/contactscraft-cli" \
  "${APP_BUNDLE}/Contents/Resources/contactscraft.icns" \
  "${APP_BUNDLE}/Contents/Resources/LICENSE-MIT" \
  "${APP_BUNDLE}/Contents/Resources/LICENSE-APACHE" \
  "${APP_BUNDLE}/Contents/Resources/NOTICE"; do
  if [[ ! -e "${required_path}" ]]; then
    echo "ERROR: Missing required bundle file: ${required_path}" >&2
    exit 1
  fi
done

/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "${PLIST}" >/dev/null
/usr/libexec/PlistBuddy -c "Print :NSContactsUsageDescription" "${PLIST}" >/dev/null

echo "==> Checking deep strict code signature on ${APP_BUNDLE}..."
codesign --verify --deep --strict --verbose=2 "${APP_BUNDLE}"

SIGN_INFO="$(codesign -dv --verbose=4 "${APP_BUNDLE}" 2>&1)"
echo "${SIGN_INFO}"

if [[ "${REQUIRE_NOTARIZED}" == "1" ]]; then
  if echo "${SIGN_INFO}" | grep -q "Signature=adhoc"; then
    echo "ERROR: Refusing to release ad-hoc signed ${APP_BUNDLE}!" >&2
    exit 1
  fi
  if echo "${SIGN_INFO}" | grep -q "TeamIdentifier=not set"; then
    echo "ERROR: TeamIdentifier is not set on ${APP_BUNDLE}!" >&2
    exit 1
  fi
  if ! echo "${SIGN_INFO}" | grep -q "Authority=Developer ID Application:"; then
    echo "ERROR: Missing 'Authority=Developer ID Application:' on ${APP_BUNDLE}!" >&2
    exit 1
  fi
  if ! echo "${SIGN_INFO}" | grep -q "runtime"; then
    echo "ERROR: Hardened Runtime flag missing on ${APP_BUNDLE}!" >&2
    exit 1
  fi

  echo "==> Validating stapled notarization ticket on ${APP_BUNDLE}..."
  xcrun stapler validate "${APP_BUNDLE}"

  echo "==> Checking Gatekeeper assessment on ${APP_BUNDLE}..."
  spctl -a -vvv -t exec "${APP_BUNDLE}"

  if [[ ! -f "${DMG_PATH}" ]]; then
    echo "ERROR: Missing expected release DMG: ${DMG_PATH}" >&2
    exit 1
  fi
  echo "==> Validating stapled notarization ticket on ${DMG_PATH}..."
  xcrun stapler validate "${DMG_PATH}"

  echo "==> Checking Gatekeeper assessment on ${DMG_PATH}..."
  spctl -a -vvv -t open --context context:primary-signature "${DMG_PATH}"
fi

echo "==> Verification passed for ${APP_BUNDLE}"
