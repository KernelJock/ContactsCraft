#!/usr/bin/env bash
set -euo pipefail

BASE_URL="${CARDDAV_URL:-http://127.0.0.1:5232}"
USER_PASS="${CARDDAV_AUTH:-demo:demo}"
USER_NAME="${USER_PASS%%:*}"
BOOK_URL="${BASE_URL}/${USER_NAME}/contacts/"

STRESS_COUNT=0
TRIGGER_CONFLICT=0

while [ $# -gt 0 ]; do
  case "$1" in
    --stress)
      STRESS_COUNT="${2:-30}"
      shift 2
      ;;
    --conflict)
      TRIGGER_CONFLICT=1
      shift
      ;;
    *)
      echo "Usage: $0 [--stress <N>] [--conflict]" >&2
      exit 1
      ;;
  esac
done

echo "Waiting for CardDAV server at ${BASE_URL}..."
for i in $(seq 1 20); do
  if curl -fsS -u "${USER_PASS}" -X PROPFIND -H "Depth: 0" "${BASE_URL}/${USER_NAME}/" >/dev/null 2>&1; then
    break
  fi
  sleep 0.5
done

echo "Creating addressbook collection at ${BOOK_URL}..."
curl -sS -u "${USER_PASS}" -X MKCOL "${BOOK_URL}" \
  -H "Content-Type: application/xml; charset=utf-8" \
  --data '<?xml version="1.0" encoding="utf-8"?>
<mkcol xmlns="DAV:" xmlns:C="urn:ietf:params:xml:ns:carddav">
  <set>
    <prop>
      <resourcetype>
        <collection/>
        <C:addressbook/>
      </resourcetype>
      <displayname>ContactsCraft Dev</displayname>
    </prop>
  </set>
</mkcol>' >/dev/null || true

put_vcard() {
  local uid="$1"
  local body="$2"
  curl -fsS -u "${USER_PASS}" -X PUT "${BOOK_URL}${uid}.vcf" \
    -H "Content-Type: text/vcard; charset=utf-8" \
    --data-binary "${body}" >/dev/null
}

if [ "${TRIGGER_CONFLICT}" -eq 1 ]; then
  STAMP="$(date -u +%H:%M:%S)"
  put_vcard "11111111-1111-4111-8111-111111111111" "BEGIN:VCARD
VERSION:3.0
UID:11111111-1111-4111-8111-111111111111
N:Rostova;Elena;;;
FN:Elena Rostova
ORG:Northstar Robotics
TITLE:Remote VP Engineering (${STAMP})
EMAIL;TYPE=WORK:elena.rostova@example.com
TEL;TYPE=CELL:+14155550101
NOTE:Updated remotely at ${STAMP} to trigger a 3-way conflict
END:VCARD"
  echo "Mutated Elena Rostova remotely on ${BOOK_URL}. Edit Elena locally and click Sync Now to trigger a 3-way conflict."
  exit 0
fi

echo "Seeding 4 baseline synthetic contacts..."
put_vcard "11111111-1111-4111-8111-111111111111" "BEGIN:VCARD
VERSION:3.0
UID:11111111-1111-4111-8111-111111111111
N:Rostova;Elena;;;
FN:Elena Rostova
ORG:Northstar Robotics
TITLE:VP of Engineering
EMAIL;TYPE=WORK:elena.rostova@example.com
TEL;TYPE=CELL:+14155550101
NOTE:Seeded from local CardDAV dev server
END:VCARD"

put_vcard "22222222-2222-4222-8222-222222222222" "BEGIN:VCARD
VERSION:3.0
UID:22222222-2222-4222-8222-222222222222
N:Chen;Marcus;;;
FN:Marcus Chen
ORG:Cascade Logistics
TITLE:Operations Director
EMAIL;TYPE=WORK:marcus.chen@example.com
TEL;TYPE=WORK:+12065550142
END:VCARD"

put_vcard "33333333-3333-4333-8333-333333333333" "BEGIN:VCARD
VERSION:3.0
UID:33333333-3333-4333-8333-333333333333
N:Okafor;Nadia;;;
FN:Nadia Okafor
ORG:Helios Design Studio
TITLE:Principal Designer
EMAIL;TYPE=WORK:nadia.okafor@example.com
TEL;TYPE=CELL:+13125550198
END:VCARD"

put_vcard "44444444-4444-4444-8444-444444444444" "BEGIN:VCARD
VERSION:3.0
UID:44444444-4444-4444-8444-444444444444
N:Vance;Julian;;;
FN:Julian Vance
ORG:Vance Architecture
TITLE:Managing Partner
EMAIL;TYPE=WORK:julian.vance@example.com
TEL;TYPE=CELL:+16465550177
END:VCARD"

if [ "${STRESS_COUNT}" -gt 0 ]; then
  echo "Seeding ${STRESS_COUNT} extra stress-test contacts..."
  for i in $(seq 1 "${STRESS_COUNT}"); do
    idx=$(printf "%04d" "${i}")
    uid="99999999-9999-4999-8999-00000000${idx}"
    put_vcard "${uid}" "BEGIN:VCARD
VERSION:3.0
UID:${uid}
N:Stress${idx};TestUser;;;
FN:TestUser Stress${idx}
ORG:Synthetic Load Labs
TITLE:QA Contact ${idx}
EMAIL;TYPE=WORK:stress.${idx}@example.com
TEL;TYPE=CELL:+1415555${idx}
END:VCARD"
  done
fi

echo "Done! Browse http://127.0.0.1:5232 (demo / demo) or sync with CONTACTSCRAFT_CARDDAV_BASE_URL=http://127.0.0.1:5232"
