# Deploy

## Login

```sh
npx @zarpa/cli login [--scopes read,write,doctor,deploy] [--project <id>] [--days 30] [--no-browser] [--json]
```

It prints an address and a code `XXXX-XXXX` (and opens the browser); the person checks the console shows the same code and approves, and may lower scopes, pick projects or shorten the lifetime, never raise them. The code lasts 10 minutes. With `--json` the first line is `{"verificationUri", "userCode", "expiresIn"}`: relay address and code to the person, then wait. The token is saved in the OS credential store (else `~/.config/zarpa/credentials.json`, mode 0600) and never printed. `npx @zarpa/cli whoami` shows organization, scopes, projects and expiry; `logout` revokes it.

## Link a folder

```sh
npx @zarpa/cli link [DIR] [--project <id> | --new <name>] [--root apps/web] [--yes] [--dry-run --json]
```

It reads the folder (never runs it): framework, static or server, commands, start command, variables the code reads. Config edits (Next.js `output: 'standalone'`, the SvelteKit or Astro Node adapter, listening on `PORT`) are shown as a diff and written only with consent or `--yes`, never into uncommitted files unless `--allow-dirty`. Then it picks or creates the project (creating needs owner or admin), writes `zarpa.json`, `.zarpa/project.json` and `.gitignore` lines for `.zarpa/` and `.env`, adds `localhost` as a web platform, and makes a first git commit under the person's identity.

Agents: `npx @zarpa/cli link --dry-run --json` first, show the plan, then run it with consent.

## Deploy

```sh
npx @zarpa/cli deploy --schema            # collections, attributes, indexes, buckets (additive), then the doctor
npx @zarpa/cli deploy --functions         # needs the token's deploy scope
npx @zarpa/cli deploy --site [--preview]  # builds on Zarpa; prints the site and preview addresses
npx @zarpa/cli deploy --schema --functions --site
```

At least one flag; together, in that order. Every check (deploy scope, runtimes, paths, key scan, sizes, required variables) runs before the first write. Never uploaded: `.git`, `node_modules`, `.zarpa/`, `.env*`, `.npmrc`, `*.pem`, `*.key` and other secret files; a symbolic link stops the upload; a secret in any uploaded file blocks it, naming file and line.

A folder acts only on a project chosen for it (`init` there, `link`, or `--project <id>` once); a cloned repository's `.zarpa/project.json` is not trusted.

## With MCP tools

Small apps: `site op=deploy id=<site> files={"index.html":"..."}` (max 256 KiB; `build="npm ci && npm run build" output=dist` builds on Zarpa), then `site op=status id=<site>` until ready (address and preview). Larger folders: the CLI; changing a deployed app: [Agents and MCP](agents.md). Code needs the deploy scope.

## Previews and rollback

- `--preview`: builds, keeps the active deployment; open the printed preview host.
- `npx @zarpa/cli site rollback [--to <deploymentId>]`: activates the previous ready deployment, no rebuild.
- `npx @zarpa/cli site list`: address and deployments, newest first.
- On every push and pull request: [GitHub](github.md).
- `npx @zarpa/cli site download [--deployment <id>] [--out dir] [--archive]` and `npx @zarpa/cli fn download <id>`: a deployment's uploaded code into a new folder (secret files were never uploaded).

## Schema changes

`deploy --schema` never removes or alters; a change that would exits 4.
- `npx @zarpa/cli schema diff [--json]`: what `zarpa.json` adds, what differs, what only the project has (exit 1 when they differ).
- `npx @zarpa/cli schema prune [--yes]`: deletes indexes, attributes, collections and buckets `zarpa.json` lacks, with their data; with an agent token each deletion is an approval. Kinds `zarpa.json` declares none of stay unless `--all-undeclared`.
- Type changes: add a new attribute, backfill, switch the code, then remove the old one.

## CI and scripts

Set `ZARPA_TOKEN` to an agent token with the job's scopes (`deploy` for code); there is no token flag. `ZARPA_ENDPOINT` or `--endpoint` picks the engine (plain `http` only for localhost); a project folder never chooses where the token goes.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | success |
| 1 | runtime error, failed build, critical or high doctor findings, a key in the upload |
| 2 | usage error, invalid manifest, untrusted endpoint, folder not chosen, unknown runtime, token without `deploy` |
| 3 | the engine lacks a capability the template needs |
| 4 | the schema change would be destructive |

Errors print a `Fix:` line; `--json` errors are `{"error": {"type", "message", "fix"}}`. See [errors](errors.md).
