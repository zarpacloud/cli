# Functions

Functions on runtimes `node-22` and `bun-1.3`, in isolated containers. Each run gets its own short-lived key with the function's `scopes`.

## Code

```js
// functions/digest/index.js
import { Client, Databases } from '@zarpa/sdk/server';
export default async ({ req, res, log, error }) => {
  const client = new Client()
    .setEndpoint(process.env.APPWRITE_FUNCTION_API_ENDPOINT)
    .setProject(process.env.APPWRITE_FUNCTION_PROJECT_ID)
    .setKey(req.headers['x-appwrite-key']);
  const db = new Databases(client);
  log(`trigger ${req.headers['x-appwrite-trigger']}`);
  return res.json({ ok: true });
};
```

- `req`: `method`, `path`, `headers`, `bodyText`, `bodyJson`. Return `res.json`, `res.text`, `res.send`, `res.binary`, `res.redirect` or `res.empty()`.
- Headers (the runtime keeps the Appwrite names, so functions written for Appwrite run unchanged): `x-appwrite-key` (run key), `x-appwrite-trigger` (`http`, `schedule`, `event`), `x-appwrite-user-id`/`x-appwrite-user-jwt` (a user ran it), `x-appwrite-event`.
- Always use `APPWRITE_FUNCTION_API_ENDPOINT`: in production it is the function's only way to the API.

## Declare and deploy

In [zarpa.json](zarpa-json.md) `functions[]`: `id`, `name`, `path` (folder), `runtime`, `entrypoint`, `execute`, optional `schedule`, `events`, `timeout`, `commands` (build, e.g. `npm install`), `scopes`, `variables`. Then:

```sh
npx @zarpa/cli deploy --functions     # create or update, upload, wait for the build, activate, print the URL
```

The token needs the `deploy` scope. Uploads are `.tar.gz`, at most 30 000 000 bytes (sent in 5 MiB chunks), at most 256 MiB and 20 000 files unpacked; `.git`, `node_modules`, `.env*` and other secret files are never uploaded. Builds get no variables or keys and stop after 900 s.
`npx @zarpa/cli fn download <id>` unpacks a deployment's code (default: the active one) into a new folder.

## Who may run it

- `execute`: roles allowed to run it (`users`, `team:<id>`, `label:admin`...). `[]` = server keys only. `any`/`guests` only for a webhook, with `public: true` in `zarpa.json`; the doctor flags public functions that hold write scopes (`function_execute_any`).
- Executions API: `functions.createExecution({ functionId, body, async })`; synchronous runs wait up to 30 s, `async: true` queues it (`scheduledAt` for later).
- HTTP: the function's own URL (printed by deploy), or `/v1/zarpa/fn/<projectId>/<functionId>` on the API host.

## Scopes

`scopes` are the run key's scopes (`documents.read`, `documents.write`, `files.write`...). Give the least. Sensitive scopes (`users.read`, `users.write`, `teams.write`, `providers.write`, `functions.write`, `executions.write`) make an agent's create, update, variable writes, activation and runs of that function wait for a person's approval.

## Variables

Set with `npx @zarpa/cli env set NAME --function <id>` or in the console. Secret values are write-only. Names: letters, digits, `_`; not `APPWRITE_*`, `ZARPA_*`, `OPEN_RUNTIMES_*`, `NODE_OPTIONS` or proxy names. See [variables](variables-and-secrets.md).

## Schedules and events

- `schedule`: five-field cron or `@daily`/`@hourly`..., in UTC. Each slot runs once; after downtime missed slots fire once.
- `events`: database events `databases.<db>.collections.<c>.documents.<doc>.<create|update|delete>` (any part may be `*`; also the `tables`/`rows` spelling), file events `buckets.<b>.files.<f>.<action>` and video events `videos.<v>...`. The body is the full document as of the event. Delivery is at least once and unordered: key idempotent work on `x-zarpa-delivery-id`. Undelivered events are dropped after 24 h.

## Limits

- Timeout per plan (`timeout` up to 900 s, capped by the plan); request and response bodies 10 MiB.
- Monthly executions and GB-seconds per organization: over the cap, `403 project_limit_exceeded`; scheduled and event runs are skipped.
- Concurrent runs per project are bounded: past it a synchronous run gets `429` with `Retry-After`.
- A plan without functions refuses uploads ([limits](limits-and-plans.md)).

## Inside the sandbox

- Headless Chromium needs `--no-sandbox`. No `ping`, `keyctl`, `unshare`, `mount` or IPv6.
- Child processes take 0.4–0.8 s to start: reuse them.
- Open files: 1024 per function, 8192 per app.
- Load limit: 10 s + 1 s per 16 MiB of bundle, which counts as memory.
- A new project's first call is seconds slower: warm it.
- An interrupted run ends `failed`, never retried (events, cron too): keep work idempotent. Not billed, unless your own new project caused it: then the time it ran is.
