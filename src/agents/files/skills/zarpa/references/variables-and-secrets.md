# Variables and secrets

Sites and functions have variables. A variable is **secret** unless marked `secret: false`: its value is write-only (never listed, never returned) and reaches the running server, never a site build.

## Declare them in zarpa.json

```json
"site": { "id": "web", "name": "Web", "framework": "nextjs", "adapter": "ssr",
  "variables": [
    { "name": "SESSION_SECRET", "generate": "hex:32", "description": "Signs the session cookie" },
    { "name": "SERVER_API_KEY", "generate": "apikey", "scopes": ["documents.read"] },
    { "name": "NEXT_PUBLIC_ZARPA_ENDPOINT", "secret": false, "from": "endpoint" },
    { "name": "STRIPE_KEY", "description": "Stripe secret key" }
  ] }
```

- `name`: `^[A-Z][A-Z0-9_]{1,63}$`. `secret` defaults to true, `required` to true. `default` only with `secret: false`.
- At most one source:
  - `generate`: a kind (below), set once and never replaced by later deploys.
  - `from`: `endpoint`, `projectId`, `siteUrl`, `clientKey` (the publishable key), `serverKey` (the app's server key with `serverKey.scopes`, made like `generate: "apikey"`: it never expires, and a person approves it the first time).
  - `sameAs`: `site:NAME` or `function:<id>:NAME`, one value shared (a function and the site signing the same tokens); a generated one is made once for the group.
  - none: a person sets it.
- `deploy --site` / `--functions` fills generated and derived values, then stops before uploading if a required variable has no value, listing the names and the command to run.

## Generated secrets

Prefer them for internal values (session and signing secrets, values your site and functions share, the app's API key). Made on the server, the value never passes through the agent, chat or logs; answers show only `kind`, `length` and an 8-hex `fingerprint`.

```sh
npx @zarpa/cli env generate SESSION_SECRET --kind hex:32 [--function <id>]
```

MCP: `secret op=generate project=<id> target=site:<id>|fn:<id> var=SESSION_SECRET kind=hex:32`.

- Kinds: `hex:<N>`, `base64url:<N>` (N random bytes, 16–64; `hex32` and `base64url32` still work), `uuid`, `password:<N>` (16–128 URL-safe characters), `ed25519`, `rsa:<2048|3072|4096>` (private PEM; public PEM in the non-secret `NAME_PUBLIC`, which zarpa.json does not declare), and `apikey` with `scopes` ([keys](keys.md#managed-app-keys)).
- An existing value is never replaced (`409 variable_already_exists`); deploy never replaces one either. `--overwrite` (MCP `overwrite=true`) regenerates it; an agent's request waits for a person's [approval](approvals.md).

## Setting a secret

Keys of other services (Stripe, Google, OpenAI) are typed by a person; the agent never sees them.
Ask the person to run, in their own terminal:

```sh
npx @zarpa/cli env set STRIPE_KEY                 # hidden prompt
npx @zarpa/cli env set WEBHOOK_SECRET --function hooks
```

or to paste it in the console (site or function → Variables). A piped value also works for scripts (`printf %s "$VALUE" | npx @zarpa/cli env set NAME`); a value on the command line is refused. Then deploy again.

```sh
npx @zarpa/cli env list [--json]     # names, states and sources; never values
npx @zarpa/cli env pull              # public (non-secret) values into .env.local
npx @zarpa/cli env unset NAME
```

MCP: `secret op=request project=<id> target=site:<id> var=STRIPE_KEY description=<why>` gives a console link where the person types it.

## Rules

- Names cannot start with `APPWRITE_`, `ZARPA_` or `OPEN_RUNTIMES_`, and cannot be `NODE_OPTIONS` or proxy settings (`HTTP_PROXY`...) (a site may set a public `NODE_OPTIONS` of only `--max-old-space-size=<MB>`, 256 to 4096, for its builds). Name the app's server key `SERVER_API_KEY`, not `ZARPA_API_KEY`.
- Browser values (`NEXT_PUBLIC_*`, `VITE_*`, `PUBLIC_*`) are inlined at build time, so they must be `secret: false`. Never put a secret in one.
- A secret value cannot be made non-secret; delete and recreate it.
- Function variables: at most 512 per function. Site builds receive at most 32 KiB of non-secret values.
- Function variable writes for a function with sensitive scopes, made with an agent token, wait for approval; the value waits sealed.
- `.env.local` and `.zarpa/` are git-ignored; never commit `.env` files. `zarpa init` writes `SERVER_API_KEY` into `.env.local` for local development only.

## Build versus runtime

| | Site build | Site server | Function run |
| --- | --- | --- | --- |
| Non-secret variables | yes | yes | yes |
| Secret variables | no | yes | yes |
| Keys | none | from a variable | the run's own key (`x-appwrite-key`) |
