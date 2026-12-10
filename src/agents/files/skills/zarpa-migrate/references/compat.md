# Compatibility

Compatible with Appwrite: Zarpa answers the Appwrite REST API, so apps built with the official Appwrite SDKs keep working once pointed at `https://api.zarpa.run/v1` with a Zarpa project id and keys. New JavaScript and TypeScript code uses `@zarpa/sdk`. Supported SDK ranges: `appwrite` (web) `>=29.3.1 <30` and `node-appwrite` `>=32.1.0 <33`. Anything not served answers `501 general_not_implemented`.

## Services

| Service | Status | Not served |
| --- | --- | --- |
| Databases / TablesDB | partial | relationship and spatial attributes, attribute updates, bulk writes, reads inside a transaction |
| Account | partial | magic URL, email or phone OTP, MFA, passkeys, phone sign-in, account deletion; OAuth2 only Google, GitHub, Microsoft |
| Users | partial | identities, targets, MFA, JWTs, impersonation |
| Teams | partial | team logs |
| Storage | full | |
| Functions | partial | templates, usage; runtimes `node-22`, `bun-1.3` only |
| Sites | partial | templates, usage; Node runtimes only |
| Messaging | partial | email only (SMS, push, topics, subscribers, targets, cc/bcc, attachments not served) |
| Realtime | partial | events for documents and rows only |
| Videos | partial | HEVC and VP9 (H.264 only); realtime video channels |
| Avatars, Locale, GraphQL | none | generate images in your app or a function; read the locale from the request; use REST |

## Zarpa additions

Column rules, sub-teams (`parentId`), rooms, publishable keys (`zpk_`) with `requireClientKey`, key contexts (`server`/`browser`/`any`), signed file links, approvals for agents, `users.status.read`, `fix` in error bodies. Appwrite SDKs ignore what they do not know.

## Differences that bite

- Function events are database events only plus file and video events; Appwrite also has users, teams and others.
- Realtime: an API key cannot open a connection; nothing is replayed after a reconnect.
- Function variables cannot be named `NODE_OPTIONS` or proxy settings; site builds never see secret variables.
- A browser request with a `server`-context secret key is refused (Appwrite allows it).
- `x-appwrite-country-code` reaches functions empty.
- Git deployments ([GitHub](github.md)): link with `GET|PUT|DELETE /v1/sites/{id}/vcs` (or `/v1/functions/{id}/vcs`); the `installationId` and `provider*` parameters of a site or function still answer `501`. `POST .../deployments/vcs` takes only `type: "branch"` (an empty `reference` is the production branch) and answers the run, not the deployment.

## Scan an existing app

```sh
npx @zarpa/cli doctor --compat [--json]
```

Local and read-only (no project needed; at most 5 MB of source; dependencies and build outputs skipped). It finds Appwrite (`appwrite`, `node-appwrite`, `react-native-appwrite`), Supabase (`@supabase/supabase-js`, `.from(`, `.rpc(`, `auth.`, `storage.from(`, `channel(`, RLS policies), Firebase (`firebase`, `firebase-admin`, Firestore, Auth, Storage, callable functions, `firestore.rules`) and PocketBase (`pocketbase`, `new PocketBase(`, `pb.collection(…)` record and auth calls, `subscribe`, `filter` strings with the `Query` calls they become, `expand`, `pb.files`, `pb_hooks`, `pb_migrations`) usage, file by file, with `supported`, `partial` or `unsupported`, the Zarpa alternative and a migration plan. Run it before [migrating](migrate.md).
