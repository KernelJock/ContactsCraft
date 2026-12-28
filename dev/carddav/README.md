# Local CardDAV Dev Environment

A lightweight, isolated [Radicale](https://radicale.org/) CardDAV server for testing ContactsCraft's CardDAV two-way sync without touching a real iCloud account.

## Option A: Local Zero-Docker (`uvx`, fastest)

```bash
./dev/carddav/run-local.sh
```

## Option B: Docker Compose

```bash
docker compose -f dev/carddav/docker-compose.yml up -d --build
```

Both options listen on `http://127.0.0.1:5232` with synthetic local-only credentials `demo` / `demo` (configured in `dev/carddav/users`).

## Seed Synthetic Sample Contacts

In a second terminal:

```bash
./dev/carddav/seed.sh
```

This creates the `/demo/contacts/` addressbook and uploads 4 synthetic `.vcf` contacts.

## Run ContactsCraft Against Local CardDAV

```bash
CONTACTSCRAFT_CARDDAV_BASE_URL=http://127.0.0.1:5232 \
  cargo run -p contactscraft -- \
  --db /tmp/cc-carddav-dev/hub.sqlite \
  --backup-dir /tmp/cc-carddav-dev/backups \
  --no-keychain
```

In the app, open **Sync Sources → Add Sync Source → Apple iCloud CardDAV** and enter:
- **Apple ID / Username:** `demo`
- **App-Specific Password:** `demo`

Click **Connect**, then **Sync Now** to pull, edit, create, and delete contacts against the local server.

## Run Automated Two-Way Sync Smoke Test

Verify pull, idempotency, create, update, second-hub verification, and delete against the live server:

```bash
CONTACTSCRAFT_CARDDAV_BASE_URL=http://127.0.0.1:5232 \
  cargo run -p contactscraft-engine --example carddav_smoke
```

## Reset / Teardown

- Local (`uvx`): stop `run-local.sh` and `rm -rf /tmp/cc-carddav-data`
- Docker: `docker compose -f dev/carddav/docker-compose.yml down -v`
