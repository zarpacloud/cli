---
name: zarpa
description: Build apps on Zarpa, the Appwrite-compatible backend and hosting platform. Use when the user mentions Zarpa, zarpa.json, api.zarpa.run, zk_/zpk_/zat_ keys, or builds data, auth, permissions, files, functions, realtime, rooms, mail or video for a Zarpa project. Covers collections and permissions, keys, sign-in, server code and the SDKs.
license: MIT
---
# Zarpa: building an app

Zarpa serves the Appwrite REST API (use `appwrite` 29.x in browsers and `node-appwrite` 32.x on servers, or `@zarpa/sdk`) plus Zarpa additions: column rules, sub-teams, rooms, publishable keys and approvals for agents. The project manifest is `zarpa.json`. For login, deploy, variables, errors and restore use the `zarpa-deploy` skill; for moving from Appwrite, Supabase or Firebase use `zarpa-migrate`.

## Non-negotiable rules

1. A secret key (`zk_`) never reaches browser or mobile code, a `NEXT_PUBLIC_*`/`VITE_*`/`PUBLIC_*` variable, a log, or the repository. Browsers use user sessions and the publishable key (`zpk_`).
2. Never ask the person to paste a secret into the chat and never print one. Secrets are set by the person in their terminal or the console.
3. Never give `any` or `guests` a write permission. `read("any")` only for data meant to be public; public writes go through a server route with a key.
4. Multi-tenant data: document permissions per team, never `read("users")` on the collection.
5. Derive the user from a session or JWT on the server; never trust a user id sent in a request body. Admin checks use labels (`label:admin`), which only a server key can set.
6. Give keys and functions the fewest scopes that work.
7. Operations that wait for an approval are reported to the person, not retried.

## Workflow

1. Read `zarpa.json` if it exists; otherwise see `references/zarpa-json.md`.
2. Schema: add collections, attributes and indexes to `zarpa.json` with explicit `permissions` and `documentSecurity`; apply with `npx @zarpa/cli deploy --schema` (additive only).
3. Code: browser reads and writes as the signed-in user; anything that needs a key runs in a server route or a function.
4. Check: `npx @zarpa/cli doctor --json`; fix critical and high findings before shipping.
5. Before launching, check `npx @zarpa/cli usage` and keep traffic low: hashed assets, WebP previews, video through the video API, `Query.select` and cursors (`references/traffic.md`).

## Reference (read only what the task needs)

- `references/zarpa-json.md`: the manifest, every block, what each deploy step applies
- `references/permissions.md`: roles, collection/document/column permissions, teams, sub-teams, the organization pattern
- `references/keys.md`: `zk_`, `zpk_`, `zat_`, key contexts, `requireClientKey`, `users.status.read`
- `references/auth.md`: sign-in, JWT to your server, SSR sessions, OAuth2, verification and recovery
- `references/database.md`: attributes, indexes, documents, queries, transactions, schema changes
- `references/files.md`: buckets, uploads, previews, file tokens and signed links
- `references/functions.md`: code shape, deploy, execute roles, scopes, variables, events, cron, limits
- `references/realtime.md`: channels, credentials, delivery and limits
- `references/rooms.md`: rules, joining, messages, presence, shared state, server authority, game rooms, matchmaking, leaderboards
- `references/games.md`: multiplayer games by genre (turn-based, real-time, persistent, social), what the worker checks, a security checklist
- `references/mail.md`: the project's own provider, sending, system templates, resend and retry
- `references/text-messages.md`: SMS and WhatsApp with the project's own provider, daily caps, opt-outs, templates
- `references/privacy.md`: users delete their account or download their data (LGPD, GDPR, LOPDP, CCPA)
- `references/video.md`: videos, renditions, captions, playback
- `references/sdk.md`: Appwrite SDKs and `@zarpa/sdk`
- `references/saas-domains.md`: multi-tenant apps: customers' own domains, domain events, host to tenant
- `references/limits-and-plans.md`: plan limits and fixed limits
- `references/traffic.md`: keeping traffic low, usage, what stops at a limit
- `references/compat.md`: what is served, what answers 501
- `references/agents.md`: the MCP server and its tools
- `references/errors.md`: every fix id and the common error types
