---
name: zarpa-migrate
description: Move an app to Zarpa from Appwrite, Supabase, Firebase or PocketBase. Use when the user asks about Appwrite migration, moving off Supabase, Firebase or PocketBase, Appwrite compatibility, which Appwrite features Zarpa supports, or importing users, data and files into Zarpa.
license: MIT
---
# Zarpa: migrating an app

Zarpa answers the Appwrite REST API, so Appwrite apps move by changing the endpoint, project id and keys and importing the data. Supabase, Firebase and PocketBase apps move their users and data, and their client code is rewritten to `@zarpa/sdk` (or, outside JavaScript, the Appwrite SDKs pointed at `https://api.zarpa.run/v1`).

## Steps

1. Scan: `npx @zarpa/cli doctor --compat --json` (local, read-only). Show the person what is supported, partial and unsupported, file by file.
2. Link the folder to a Zarpa project (`zarpa-deploy` skill).
3. Import (each command has `--dry-run`; run it first and show the report):
   - Appwrite: `npx @zarpa/cli import appwrite --endpoint <url> --project <id>`. The person provides the Appwrite key through `APPWRITE_API_KEY` or the hidden prompt.
   - Supabase: `npx @zarpa/cli import supabase` (database URL from `SUPABASE_DB_URL` or the hidden prompt, used read-only).
   - Firebase: `npx @zarpa/cli import firebase --users users.json` after `firebase auth:export users.json --format=json`.
   - PocketBase (0.23+): `npx @zarpa/cli import pocketbase --url <server>` with `POCKETBASE_TOKEN`, or `POCKETBASE_ADMIN_EMAIL` and `POCKETBASE_ADMIN_PASSWORD` (or the hidden prompt). Passwords are kept through the SQL API (0.39+) or `--sqlite` with a consistent copy of `pb_data/data.db` (read-only); otherwise users must reset them. Relations become plain ids.
4. Code: swap the endpoint and project id; server code gets a new `zk_` key with only the scopes it needs; browsers get a `zpk_` key if the project requires one.
5. Permissions: translate RLS policies, security rules or PocketBase API rules into collection and document permissions (checklists come from the import), then `npx @zarpa/cli doctor`.
6. Deploy, test sign-in (sessions are not copied: people sign in again) and switch traffic.

## Rules

- Source credentials (Appwrite key, Supabase database URL, Firebase hash key, PocketBase superuser token or password) are given by the person through the environment or the hidden prompt, never in chat or as arguments.
- Do not promise features the compatibility table marks unsupported; propose the alternative it names.
- Imported password hashes are never printed or stored in files.

## Reference

- `references/compat.md`: services, SDK versions, differences, the scan
- `references/migrate.md`: import commands, what is copied and what is not
- `references/permissions.md`: the permission model to translate into
- `references/auth.md`, `references/database.md`, `references/files.md`, `references/functions.md`, `references/realtime.md`: target APIs
- `references/deploy.md`: linking and deploying
- `references/errors.md`: fix ids
