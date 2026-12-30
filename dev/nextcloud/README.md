# Local Nextcloud Dev Environment

A lightweight, isolated Nextcloud container for testing ContactsCraft's **Nextcloud Login Flow v2** browser sign-in, CardDAV `CATEGORIES` group sync, writable addressbook preference, and app-password revocation locally.

## Start

```bash
docker compose -f dev/nextcloud/docker-compose.yml up -d
```

First boot takes roughly 20–60 seconds. Check readiness with:

```bash
curl -s http://127.0.0.1:8088/status.php
```

Wait until `"installed":true` appears.

## Verify Login Flow v2 Endpoint

```bash
curl -fsS -X POST -A "ContactsCraft/dev" http://127.0.0.1:8088/index.php/login/v2
```

## Optional: Install the Nextcloud Contacts Web App

```bash
docker exec -u www-data contactscraft-nextcloud-dev php occ app:install contacts
```

## Local Synthetic Credentials

- **Server URL:** `http://127.0.0.1:8088`
- **Username:** `demo`
- **Password:** `demo-local-only`

## Connect ContactsCraft

```bash
cargo run -p contactscraft -- \
  --db /tmp/cc-nextcloud-dev/hub.sqlite \
  --backup-dir /tmp/cc-nextcloud-dev/backups \
  --no-keychain
```

In the app, open **Sync Sources → + Add Source → Other Email / Server → Nextcloud**, enter `http://127.0.0.1:8088`, and click **Sign in with Nextcloud**.

## Teardown / Reset

```bash
docker compose -f dev/nextcloud/docker-compose.yml down -v
```
