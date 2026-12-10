# SDKs

JavaScript and TypeScript apps use `@zarpa/sdk`: `@zarpa/sdk` in the browser and `@zarpa/sdk/server` on servers. Set the endpoint to the Zarpa API (`https://api.zarpa.run/v1`, or `https://<host>/v1` on your own server) and the project id; plain `http` only for localhost.

```ts
import { Client } from '@zarpa/sdk';
const client = new Client().setEndpoint('https://api.zarpa.run/v1').setProject(projectId);
```

Send the publishable key from browsers when the project uses one: `createBrowserClient(cfg)` does it, or `applyClientKey(client, cfg)` on a client you built.

## @zarpa/sdk

Exports `Client`, `Account`, `Databases`, `Storage`, `Query`, `ID`, `Permission`, `Role` and these helpers:

| Import | Use |
| --- | --- |
| `readPublicConfig(env)` | reads `NEXT_PUBLIC_ZARPA_ENDPOINT`, `_PROJECT`, `_DATABASE`, `_CLIENT_KEY`; write each `process.env.X` out literally so the bundler inlines it |
| `createBrowserClient(cfg)` | `{client, account, databases, storage...}` with the publishable key |
| `collection<T>(databases, db, id)` | typed `get`, `list`, `listAll` (throws past `max`), `listUpTo` (returns `truncated`), `create`, `update`, `remove` |
| `perm.org(teamId, {read, write})`, `perm.owner(userId)`, `perm.publicRead()`, `perm.merge(...)` | permission strings, ids checked |
| `auth.oauthUrl` / `auth.completeOAuth` | OAuth2 token flow with a checked `state` |
| `rooms.join(client, roomId, opts)` | [rooms](rooms.md) |
| `files.tokenUrl(cfg, {...})` | a link from a file token |

`@zarpa/sdk/server` (Node runtime only; importing it from client code fails the build) also exports the server classes (`Client`, `Databases`, `Users`...) and:

| Import | Use |
| --- | --- |
| `readServerConfig(process.env)` | adds the server key `SERVER_API_KEY`; refuses a `zpk_` there and refuses to run when a `NEXT_PUBLIC_` key variable is set |
| `createServerClient(cfg)` | key client: `{client, databases, users, teams...}`; throws in a browser |
| `createGuestClient(publicCfg)` | reads only, as an anonymous visitor: public pages never use the key |
| `createSessionClient(publicCfg, {session} or {jwt})` | SSR as the signed-in user |
| `userFromJwt(publicCfg, jwt)` | the user behind a browser JWT, or `null` |
| `access(client).set/get` | [column rules](permissions.md#column-rules) |
| `files.signedUrl`, `files.revokeSignedUrls` | signed file links |
| `rooms.server(client)` | server authority over rooms |
| `domains(client)`, `tenants.createResolver(...)`, `tenants.hostOf(req)` | [customers' own domains](saas-domains.md) and host to tenant |

Never pass the server config to client components or logs. Public pages read through the guest client so permissions decide what a visitor sees.

## Errors

SDK calls throw an exception with `code` (HTTP status), `type` (for example `user_unauthorized`) and `message`. Zarpa error bodies may add a `fix` object: `JSON.parse(error.response).fix` (`response` is the raw body text; guard the parse) ([errors](errors.md)).

## Other languages (compatible with Appwrite)

Flutter, Python, Kotlin, Swift and other languages use the official Appwrite SDKs pointed at `https://api.zarpa.run/v1`; they work for the served services ([compat](compat.md)). Only the TypeScript SDKs are tested.
