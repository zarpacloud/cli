# Quickstart

Zarpa is a backend and hosting platform that speaks the Appwrite API: databases, auth, files, functions, realtime, rooms, mail and sites (static or Node apps with a server). Apps use the official `appwrite` / `node-appwrite` SDKs or `@zarpa/sdk`.

## Install

The CLI is a single binary named `zarpa`, from a release archive (check it against `SHA256SUMS`) or built from its repository. Commands below write `npx @zarpa/cli`; with the binary on `PATH`, drop `npx`.

## Any app folder

```sh
npx @zarpa/cli login              # prints a code, opens the console: the person checks the code and approves
npx @zarpa/cli link               # detect the app, fix its config (asks first), pick or create the project
npx @zarpa/cli deploy --site      # upload, build on Zarpa, print the URL
```

`login` keeps the token in the OS credential store; it is never printed. CI sets `ZARPA_TOKEN` instead.

`link` writes `zarpa.json` (schema version 2), `.zarpa/project.json` and `.gitignore` lines, and starts a git repository when there is none. `--dry-run --json` prints the plan and writes nothing. See [deploy](deploy.md) and [sites](sites.md).

## From a template

```sh
npx @zarpa/cli templates                    # the list
npx @zarpa/cli init --template blog         # files, project, schema, demo data, .env.local, npm install
cd blog && npm run dev
```

`init` writes `.env.local` with `NEXT_PUBLIC_ZARPA_ENDPOINT`, `NEXT_PUBLIC_ZARPA_PROJECT`, `NEXT_PUBLIC_ZARPA_DATABASE`, `NEXT_PUBLIC_ZARPA_CLIENT_KEY` (when the template has one) and the server key `ZARPA_API_KEY` (server code only). If it stops halfway, run `npx @zarpa/cli init --resume` inside the folder.

## Then

- Schema: declare collections in [zarpa.json](zarpa-json.md), then `npx @zarpa/cli deploy --schema` (additive only).
- Functions: `npx @zarpa/cli deploy --functions` ([functions](functions.md)).
- Secrets: the person sets them with `npx @zarpa/cli env set NAME` or in the console ([variables](variables-and-secrets.md)); Zarpa generates internal ones (`npx @zarpa/cli env generate`).
- Security check: `npx @zarpa/cli doctor` ([doctor](doctor.md)).

## Rules for agents

1. Never ask for a secret in chat, never pass one as an argument, never print one. The person types it in `npx @zarpa/cli env set` or in the console.
2. Secret keys (`zk_`) live on servers only. Browsers and mobile apps use a publishable key (`zpk_`) and user sessions. See [keys](keys.md).
3. Never grant `read("any")` on data that is not meant to be public, and never write permissions for `any`/`guests`. See [permissions](permissions.md).
4. Deletes, new web platforms, sensitive function scopes and user credential changes made with an agent token wait for a person's approval. Report the approval and continue. See [approvals](approvals.md).
5. When a command or API call fails, read its `fix` (id, kind, command) and do that. See [errors](errors.md).

## Choosing how a site runs

Pick the first that fits and tell the person why. `npx @zarpa/cli link --dry-run --json` proposes one (`mode`, `why`).

| Mode | When | Cost |
| --- | --- | --- |
| **Static** (page or web app) | the browser does the work and reads data with the SDK or functions (React, Vite, Astro) | included, fastest |
| **App with a server** (`adapter: "ssr"`) | pages built on the server: SEO, a session, secrets on the server. It sleeps between visits; the first visit after takes a few seconds | included |
| **Always-on app** | a website, bot, dashboard or API that must never sleep: in-process queues or timers (`setInterval`, bullmq), state in memory, no cold start | the plan's app compute first (Pro: a 512 MB app all month); then 512 MB $9, 1 GB $15, 2 GB $27, 4 GB $48 a month at most |

Not reasons for always-on: WebSockets (no app gets them; use [realtime](realtime.md) or rooms) and scheduled jobs (a function with `schedule`).

### Asking for always-on

- It costs money: an agent never turns it on alone. `npx @zarpa/cli site always-on --size 1gb` (or MCP `site op=always_on id memory=1024`) asks; an owner or admin approves (`site.always_on`, [approvals](approvals.md)).
- `npx @zarpa/cli site always-on --off` (MCP `memory=0`) or a smaller size lowers the bill at once, no approval.
- Paid plans only, not on a free trial ([errors](errors.md) `always_on_needs_paid_plan`). The organization's maximum: Pro 4 GB, Scale 8 GB, Team 16 GB (`403`, `limit.key` `always_on_mb`). A full server answers `limit.key` `always_on_capacity` with the MB free in `limit.cap`: offer the largest size that fits.
- It applies within seconds, without a new deployment; billing starts when the app runs. When payment fails the app keeps running for the 7-day grace, then stops; it comes back when the organization pays.
