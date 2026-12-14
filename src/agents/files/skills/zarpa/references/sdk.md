# SDKs

Apps talk to Zarpa with the official Appwrite SDKs: `appwrite` 29.x in the browser and `node-appwrite` 32.x on servers. Set the endpoint to the Zarpa API root (`https://<host>/v1`) and the project id; plain `http` only for localhost.

```ts
import { Client } from 'appwrite';
const client = new Client().setEndpoint('https://api.zarpa.run/v1').setProject(projectId);
```

Send the publishable key from browsers when the project uses one: `client.headers['X-Zarpa-Client-Key'] = 'zpk_...'`, or `applyClientKey(client, cfg)` from `@zarpa/sdk`.

## @zarpa/sdk

Thin helpers over those SDKs (peer dependencies `appwrite` `>=29.3.1 <30`, optional `node-appwrite` `>=32.1.0 <33`).

| Import | Use |
| --- | --- |
| `readPublicConfig(env)` | reads `NEXT_PUBLIC_ZARPA_ENDPOINT`, `_PROJECT`, `_DATABASE`, `_CLIENT_KEY`; write each `process.env.X` out literally so the bundler inlines it |
| `createBrowserClient(cfg)` | `{client, account, databases, storage...}` with the publishable key |
| `collection<T>(databases, db, id)` | typed `get`, `list`, `listAll` (throws past `max`), `listUpTo` (returns `truncated`), `create`, `update`, `remove` |
| `perm.org(teamId, {read, write})`, `perm.owner(userId)`, `perm.publicRead()`, `perm.merge(...)` | permission strings, ids checked |
| `auth.oauthUrl` / `auth.completeOAuth` | OAuth2 token flow with a checked `state` |
| `rooms.join(client, roomId, opts)` | [rooms](rooms.md) |
| `files.tokenUrl(cfg, {...})` | a link from a file token |

`@zarpa/sdk/server` (Node runtime only; importing it from client code fails the build):

| Import | Use |
| --- | --- |
| `readServerConfig(process.env)` | adds `SERVER_API_KEY` (else the older `ZARPA_API_KEY`); refuses a `zpk_` there and refuses to run when `NEXT_PUBLIC_SERVER_API_KEY` or `NEXT_PUBLIC_ZARPA_API_KEY` is set |
| `createServerClient(cfg)` | key client: `{client, databases, users, teams...}`; throws in a browser |
| `createGuestClient(publicCfg)` | reads only, as an anonymous visitor: public pages never use the key |
| `createSessionClient(publicCfg, {session} or {jwt})` | SSR as the signed-in user |
| `userFromJwt(publicCfg, jwt)` | the user behind a browser JWT, or `null` |
| `access(client).set/get` | [column rules](permissions.md#column-rules) |
| `files.signedUrl`, `files.revokeSignedUrls` | signed file links |
| `rooms.server(client)` | server authority over rooms |
| `cron(schedule, name, fn)`, `claimRun(name)` | a scheduled job runs in one container only ([sites](sites.md)) |
| `domains(client)`, `tenants.createResolver(...)`, `tenants.hostOf(req)` | [customers' own domains](saas-domains.md) and host to tenant |

Never pass the server config to client components or logs. Public pages read through the guest client so permissions decide what a visitor sees.

## Local development

An agent on the web reaches Zarpa over MCP and cannot write files on the person's computer. The person (or an agent working in the app folder) runs:

```sh
npx @zarpa/cli keys create --name local-dev --scopes documents.read --env-file .env.local --var SERVER_API_KEY --expires 90d
npx @zarpa/cli env pull --with-project    # also ZARPA_ENDPOINT and ZARPA_PROJECT_ID
```

`keys create` writes only that line (file mode 0600), adds the file to `.gitignore` and never prints the key. Deployed apps get their key from a [generated variable](keys.md#managed-app-keys) instead.

## Errors

Appwrite SDKs throw `AppwriteException` with `code` (HTTP status), `type` (for example `user_unauthorized`) and `message`. Zarpa error bodies may add a `fix` object: `JSON.parse(error.response).fix` (`response` is the raw body text; guard the parse) ([errors](errors.md)).

## Other languages

Any Appwrite server SDK that speaks the same REST API works for the served services; only the TypeScript SDKs are tested.
