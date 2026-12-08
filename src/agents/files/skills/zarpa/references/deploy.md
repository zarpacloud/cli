# Deploy

## Login

```sh
npx zarpa login [--scopes read,write,doctor,deploy] [--project <id>] [--days 30] [--no-browser] [--json]
```

It prints an address and a code `XXXX-XXXX` (and opens the browser). The person checks that the console shows the same code and approves; they may lower scopes, pick projects and shorten the lifetime, never raise them. The code lives 10 minutes. With `--json` the first line is `{"verificationUri", "userCode", "expiresIn"}`: relay the address and code to the person, then wait. The token is saved in the OS credential store (else `~/.config/zarpa/credentials.json`, mode 0600) and never printed. `npx zarpa whoami` shows organization, scopes, projects and expiry; `npx zarpa logout` revokes it.

## Link a folder

```sh
npx zarpa link [DIR] [--project <id> | --new <name>] [--root apps/web] [--yes] [--dry-run --json]
```

It reads the folder (never runs it): framework, static or server, commands, start command, the variables the code reads. Config edits (Next.js `output: 'standalone'`, the SvelteKit or Astro Node adapter, listening on `PORT`) are shown as a diff and written only with consent or `--yes`, never into files with uncommitted changes unless `--allow-dirty`. Then it picks or creates the project (creating needs the owner or admin role), writes `zarpa.json`, `.zarpa/project.json`, `.gitignore` lines for `.zarpa/` and `.env` files, adds `localhost` as a web platform, and starts a git repository with a first commit under the person's own git identity.

Agents: run `npx zarpa link --dry-run --json` first, show the plan, then run it with the person's consent.

## Deploy

```sh
npx zarpa deploy --schema                # collections, attributes, indexes, buckets (additive), then the doctor
npx zarpa deploy --functions             # needs the token's deploy scope
npx zarpa deploy --site [--preview]      # builds on Zarpa; prints the site address and the preview address
npx zarpa deploy --schema --functions --site
```

At least one flag is required; together they run in that order. Every check (deploy scope, runtimes, paths, key scan, sizes, required variables) runs before the first write. Never uploaded: `.git`, `node_modules`, `.zarpa/`, `.env*`, `.npmrc`, `*.pem`, `*.key` and other secret files; a symbolic link stops the upload; a secret found in any uploaded file blocks it, naming the file and line.

A folder acts only on a project chosen for it: `init` in that folder, `link`, or once `--project <id>` for a folder you created yourself. A cloned repository's `.zarpa/project.json` is not trusted.

## Previews and rollback

- `--preview`: build and keep the active deployment; open the printed preview host.
- `npx zarpa site rollback [--to <deploymentId>]`: activates the previous ready deployment; nothing is rebuilt.
- `npx zarpa site list`: the address and deployments, newest first.
- On every push and pull request: [GitHub](github.md).
- `npx zarpa site download [--deployment <id>] [--out dir] [--archive]` and `npx zarpa fn download <id>`: a deployment's uploaded code into a new folder (secret files were never uploaded).

## Schema changes

`deploy --schema` never removes or alters; a change that would needs exits 4.
- `npx zarpa schema diff [--json]`: what `zarpa.json` adds, what differs, what only the project has (exit 1 when they differ).
- `npx zarpa schema prune [--yes]`: deletes indexes, attributes, collections and buckets `zarpa.json` lacks, with their data. With an agent token each deletion becomes an approval. Kinds `zarpa.json` declares none of are kept unless `--all-undeclared`.
- Type changes: add a new attribute, backfill, switch the code, then remove the old one.

## CI and scripts

Set `ZARPA_TOKEN` to an agent token with the scopes the job needs (`deploy` for code); there is no token flag. `ZARPA_ENDPOINT` or `--endpoint` picks the engine (plain `http` only for localhost). The token is only sent to that trusted engine; a project folder never chooses it.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | success |
| 1 | runtime error, failed build, critical or high doctor findings, a key in the files to upload |
| 2 | usage error, invalid manifest, untrusted endpoint, folder not chosen for the project, unknown runtime, token without `deploy` |
| 3 | the engine lacks a capability the template needs |
| 4 | the schema change would be destructive |

Errors print a `Fix:` line; `--json` errors are `{"error": {"type", "message", "fix"}}`. See [errors](errors.md).
