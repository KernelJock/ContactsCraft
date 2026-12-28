#!/usr/bin/env bash
set -euo pipefail

# Build, assemble, and sign dist/macos/ContactsCraft.app from the pure-Rust binary.
# Usage: ./packaging/macos/package.sh [--require-developer-id] [version]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
REQUIRE_DEV_ID="${REQUIRE_RELEASE_SIGNING:-0}"
VERSION=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --require-developer-id)
      REQUIRE_DEV_ID="1"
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
SHORT_VERSION="${VERSION%%-*}"

OUT_DIR="${ROOT_DIR}/dist/macos"
APP_BUNDLE="${OUT_DIR}/ContactsCraft.app"
CONTENTS_DIR="${APP_BUNDLE}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"
BIN_SRC="${ROOT_DIR}/target/release/contactscraft"
CLI_BIN_SRC="${ROOT_DIR}/target/release/contactscraft-cli"
ICON_SRC="${ROOT_DIR}/assets/app-icon/contactscraft.icns"
PLIST_SRC="${ROOT_DIR}/apps/contactscraft/Info.plist"
ENTITLEMENTS="${ROOT_DIR}/packaging/macos/entitlements.plist"

echo "==> Building release binaries (version=${VERSION})..."
(cd "${ROOT_DIR}" && cargo build --release --bin contactscraft --bin contactscraft-cli)

echo "==> Assembling ${APP_BUNDLE}..."
rm -rf "${APP_BUNDLE}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"
cp "${BIN_SRC}" "${MACOS_DIR}/contactscraft"
cp "${CLI_BIN_SRC}" "${MACOS_DIR}/contactscraft-cli"
chmod +x "${MACOS_DIR}/contactscraft" "${MACOS_DIR}/contactscraft-cli"
cp "${ICON_SRC}" "${RESOURCES_DIR}/contactscraft.icns"
cp "${PLIST_SRC}" "${CONTENTS_DIR}/Info.plist"
cp "${ROOT_DIR}/LICENSE-MIT" "${ROOT_DIR}/LICENSE-APACHE" "${ROOT_DIR}/NOTICE" "${RESOURCES_DIR}/"

/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${VERSION}" "${CONTENTS_DIR}/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${SHORT_VERSION}" "${CONTENTS_DIR}/Info.plist"

echo "==> Stripping extended attributes from ${APP_BUNDLE}..."
xattr -cr "${APP_BUNDLE}"

SIGN_ID="${APPLE_SIGN_IDENTITY:-${CODESIGN_IDENTITY:-}}"
if [[ -z "${SIGN_ID}" ]]; then
  SIGN_ID="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Developer ID Application:[^"]*\)".*/\1/p' | head -n 1 || true)"
fi
if [[ -z "${SIGN_ID}" && "${REQUIRE_DEV_ID}" != "1" ]]; then
  SIGN_ID="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development:[^"]*\)".*/\1/p' | head -n 1 || true)"
fi

if [[ "${REQUIRE_DEV_ID}" == "1" ]]; then
  if [[ -z "${SIGN_ID}" || "${SIGN_ID}" == "-" || "${SIGN_ID}" != "Developer ID Application:"* ]]; then
    echo "ERROR: Release build requires a 'Developer ID Application:' signing identity (got '${SIGN_ID:-<empty>}')." >&2
    exit 1
  fi
fi

if [[ -n "${SIGN_ID}" && "${SIGN_ID}" != "-" ]]; then
  SIGN_ARGS=(--force --sign "${SIGN_ID}")
  if [[ "${SIGN_ID}" == "Developer ID Application:"* ]]; then
    SIGN_ARGS+=(--options runtime --timestamp)
  fi
  echo "==> Signing ${APP_BUNDLE} inside-out with Developer identity..."
  if [[ -d "${CONTENTS_DIR}/Frameworks" ]]; then
    while IFS= read -r -d '' bin; do
      codesign "${SIGN_ARGS[@]}" "${bin}"
    done < <(find "${CONTENTS_DIR}/Frameworks" -type f \( -name "*.dylib" -o -name "*.so" -o -perm -111 \) -print0)

    while IFS= read -r -d '' fw; do
      codesign "${SIGN_ARGS[@]}" "${fw}"
    done < <(find "${CONTENTS_DIR}/Frameworks" -maxdepth 2 -type d -name "*.framework" -print0)
  fi
  while IFS= read -r -d '' bin; do
    codesign "${SIGN_ARGS[@]}" --entitlements "${ENTITLEMENTS}" "${bin}"
  done < <(find "${MACOS_DIR}" -type f -perm -111 -print0)

  codesign "${SIGN_ARGS[@]}" --entitlements "${ENTITLEMENTS}" "${APP_BUNDLE}"
else
  echo "==> Non-release build: no Developer ID identity found; applying ad-hoc signature (-)."
  codesign --force --deep --sign - "${APP_BUNDLE}"
fi

echo "==> Verifying bundle signature integrity..."
codesign --verify --deep --strict --verbose=2 "${APP_BUNDLE}"
echo "==> Packaged ${APP_BUNDLE}"
