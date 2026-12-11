# Quickstart

Zarpa is a backend and hosting platform: databases, auth, files, functions, realtime, rooms, mail and sites (static or Node apps with a server), served by the Zarpa API at `https://api.zarpa.run/v1`. JavaScript and TypeScript apps use `@zarpa/sdk`; other languages use the Appwrite SDKs pointed at the same endpoint ([compat](compat.md)).

## Install

The CLI is a single binary named `zarpa`, from a release archive (check it against `SHA256SUMS`) or built from its repository. Commands below write `npx @zarpa/cli`; with the binary on `PATH`, drop `npx`.

## Any app folder

`npx @zarpa/cli setup` does the login, the agents' skills and MCP server, and the link in one step (`--dry-run --json` shows the plan first). Or step by step:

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
- Secrets: the person sets them with `npx @zarpa/cli env set NAME` or in the console ([variables](variables-and-secrets.md)).
- Security check: `npx @zarpa/cli doctor` ([doctor](doctor.md)).

## Rules for agents

1. Never ask for a secret in chat, never pass one as an argument, never print one. The person types it in `npx @zarpa/cli env set` or in the console.
2. Secret keys (`zk_`) live on servers only. Browsers and mobile apps use a publishable key (`zpk_`) and user sessions. See [keys](keys.md).
3. Never grant `read("any")` on data that is not meant to be public, and never write permissions for `any`/`guests`. See [permissions](permissions.md).
4. Deletes, new web platforms, sensitive function scopes and user credential changes made with an agent token wait for a person's approval. Report the approval and continue. See [approvals](approvals.md).
5. When a command or API call fails, read its `fix` (id, kind, command) and do that. See [errors](errors.md).
