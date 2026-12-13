# Variables and secrets

Sites and functions have variables. A variable is **secret** unless marked `secret: false`: its value is write-only (never listed, never returned) and reaches the running server, never a site build.

## Declare them in zarpa.json

```json
"site": { "id": "web", "name": "Web", "framework": "nextjs", "adapter": "ssr",
  "variables": [
    { "name": "SESSION_SECRET", "generate": "hex32", "description": "Signs the session cookie" },
    { "name": "SERVER_API_KEY", "from": "serverKey" },
    { "name": "NEXT_PUBLIC_ZARPA_ENDPOINT", "secret": false, "from": "endpoint" },
    { "name": "NEXT_PUBLIC_ZARPA_PROJECT", "secret": false, "from": "projectId" },
    { "name": "NEXT_PUBLIC_ZARPA_CLIENT_KEY", "secret": false, "from": "clientKey" },
    { "name": "STRIPE_KEY", "description": "Stripe secret key" }
  ] }
```

- `name`: `^[A-Z][A-Z0-9_]{1,63}$`. `secret` defaults to true, `required` to true. `default` only with `secret: false`.
- At most one source:
  - `generate`: `hex32` or `base64url32`, a random value set once and never rotated by later deploys.
  - `from`: `endpoint`, `projectId`, `siteUrl`, `clientKey` (the publishable key), `serverKey` (a key minted for the app with `serverKey.scopes`).
  - `sameAs`: `site:NAME` or `function:<id>:NAME`, one value shared (a function and the site signing the same tokens).
  - none: a person sets it.
- `deploy --site` / `--functions` fills generated and derived values, then stops before uploading if a required variable has no value, listing the names and the command to run.

## Setting a secret

The agent never sees or types the value.
Ask the person to run, in their own terminal:

```sh
npx @zarpa/cli env set STRIPE_KEY                 # hidden prompt
npx @zarpa/cli env set WEBHOOK_SECRET --function hooks
```

or to paste it in the console (site or function → Variables). A piped value also works for scripts (`printf %s "$VALUE" | npx @zarpa/cli env set NAME`); a value on the command line is refused. Then deploy again.

```sh
npx @zarpa/cli env list [--json]     # names, set or missing, secret or public, source; never values
npx @zarpa/cli env pull              # public (non-secret) values into .env.local
npx @zarpa/cli env unset NAME
```

## Rules

- Names cannot start with `APPWRITE_`, `ZARPA_` or `OPEN_RUNTIMES_`, and cannot be `NODE_OPTIONS` or proxy settings (`HTTP_PROXY`...) (a site may set a public `NODE_OPTIONS` of only `--max-old-space-size=<MB>`, 256 to 4096, for its builds). Name the app's server key `SERVER_API_KEY`, not `ZARPA_API_KEY`, on a deployed site.
- Browser values (`NEXT_PUBLIC_*`, `VITE_*`, `PUBLIC_*`) are inlined at build time, so they must be `secret: false`. Never put a secret in one.
- A secret value cannot be made non-secret; delete and recreate it.
- Function variables: at most 512 per function. Site builds receive at most 32 KiB of non-secret values.
- Function variable writes for a function with sensitive scopes, made with an agent token, wait for approval; the value waits sealed.
- `.env.local` and `.zarpa/` are git-ignored; never commit `.env` files. `zarpa init` writes `ZARPA_API_KEY` into `.env.local` for local development only.

## Build versus runtime

| | Site build | Site server | Function run |
| --- | --- | --- | --- |
| Non-secret variables | yes | yes | yes |
| Secret variables | no | yes | yes |
| Keys | none | from a variable | the run's own key (`x-appwrite-key`) |
