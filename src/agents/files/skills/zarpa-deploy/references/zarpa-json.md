# zarpa.json

One file at the app's root describes what the project needs. Check it with `npx @zarpa/cli validate` (add `--template` for a template, which also requires `id`, `name`, `description`, `category`, `accent`, `requires` and `app`).

## Version 2

```json
{
  "schemaVersion": 2,
  "database": { "id": "main", "name": "Main" },
  "collections": [{
    "id": "posts", "name": "Posts", "documentSecurity": true,
    "permissions": ["create(\"users\")"],
    "attributes": [
      { "key": "title", "type": "string", "size": 200, "required": true },
      { "key": "status", "type": "enum", "elements": ["draft", "published"], "required": true }
    ],
    "indexes": [{ "key": "by_status", "type": "key", "attributes": ["status"] }]
  }],
  "buckets": [{ "id": "covers", "name": "Covers", "fileSecurity": true, "permissions": [],
    "maximumFileSize": 5000000, "allowedFileExtensions": ["jpg", "png", "webp"] }],
  "functions": [{ "id": "digest", "name": "Digest", "path": "functions/digest", "runtime": "node-22",
    "entrypoint": "index.js", "execute": [], "schedule": "0 7 * * *",
    "scopes": ["documents.read"],
    "variables": [{ "name": "DIGEST_SECRET", "sameAs": "site:DIGEST_SECRET" }] }],
  "site": { "id": "web", "name": "Web", "framework": "nextjs", "adapter": "ssr",
    "variables": [
      { "name": "DIGEST_SECRET", "generate": "hex:32" },
      { "name": "SERVER_API_KEY", "generate": "apikey", "scopes": ["documents.read"] },
      { "name": "NEXT_PUBLIC_API", "secret": false, "from": "endpoint" }
    ] },

  "rooms": [{ "id": "board-*", "permissions": ["read(\"users\")", "update(\"users\")"] }],
  "platforms": [{ "type": "web", "hostname": "shop.example.com" }]
}
```

Version 1 files keep working unchanged. Variables, function `scopes`, `rooms`, `platforms` and `site.root` (a monorepo app folder) exist only in version 2.

## Blocks

- `collections`: `id`, `name`, `documentSecurity`, `permissions`, `attributes`, `indexes`; `public: true` only when `any`/`guests` may read on purpose. Attribute types: `string` (with `size`), `integer`, `float`, `boolean`, `datetime`, `email`, `url`, `ip`, `enum` (with `elements`); `array: true` for lists. Index types: `key`, `unique`, `fulltext`.
- `buckets`: `fileSecurity`, `permissions`, `maximumFileSize` (bytes, at most 5 GB), `allowedFileExtensions`.
- `functions`: runtime `node-22`, `bun-1.5`, `bun-1.4`, `bun-1.4-browser` or `bun-1.3`; `execute` roles (`[]` = server keys only); `schedule` (cron), `events`, `timeout` (seconds), `commands` (build). [Functions](functions.md).
- `site`: `framework`, `adapter` (`static` default, or `ssr`), `installCommand`, `buildCommand`, `outputDirectory`, `fallbackFile`, `startCommand`, `staticDirectories`, `buildRuntime`, `appKind` ([Bun](bun.md)). See [sites](sites.md).
- `serverKey.scopes`: the app server's key (or an `apikey` variable). Only data scopes (`documents.*`, `rows.*`, `files.*`), `teams.*` and `users.status.read` are allowed.
- `clientKey.required`: the project then refuses guest and user requests without the publishable key.
- `seed`: demo users, teams and documents, loaded only by `zarpa init`.

`validate` refuses public writes: no `create`/`update`/`delete`/`write` for `any` or `guests` on collections or buckets, and `public: true` is required for public reads.

## What each command applies

| Command | Applies |
| --- | --- |
| `npx @zarpa/cli deploy --schema` | collections, attributes, indexes, buckets (additive: never deletes or alters), room rules and platforms |
| `npx @zarpa/cli deploy --functions` | each function: settings, code upload, build, activation, variables, scopes |
| `npx @zarpa/cli deploy --site` | the site: upload, build, activation, variables |

Combine flags; they run in that order. A change that needs a removal or a type change is refused (exit 4): see `npx @zarpa/cli schema diff` and [deploy](deploy.md#schema-changes).

## Rooms and platforms

- `rooms[]`: `id` (exact, or a prefix ending in `*`), `permissions` (only `read("role")` and `update("role")`), `maxMembers`, `graceSeconds` (0–120), `stateWriters` (`members` or `server`). Applied by `deploy --schema`, never deleted. See [rooms](rooms.md).
- `platforms[]`: `type` `web` | `flutter-web` | `android` | `ios` | `other`, `hostname` (exact or `*.domain`) or `key` (package or bundle id). For browser code on other hosts (a [custom domain](sites.md#custom-domains) too: connecting one adds no platform) and for mobile apps; an agent's addition waits for approval.
