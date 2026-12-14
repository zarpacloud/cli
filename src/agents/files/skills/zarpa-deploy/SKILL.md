---
name: zarpa-deploy
description: Deploy to Zarpa and keep it running. Use when the user asks to deploy, publish or ship to Zarpa, put a folder online, set environment variables or secrets, fix a failed Zarpa build or a fix hint, handle an approval, run zarpa doctor or roll back. Covers the zarpa CLI (login, link, deploy, env, site, doctor), static sites and Node apps with a server, previews and errors.
license: MIT
---
# Zarpa: deploying and operating

The `zarpa` CLI deploys a folder's schema, functions and site (static or a Node app with a server) to a Zarpa project; builds run on Zarpa. For building features (data, permissions, auth) use the `zarpa` skill.

## Deploy a folder

1. `npx @zarpa/cli whoami --json`; if there is no login, run `npx @zarpa/cli login --json`, relay the address and the code to the person, and wait while they approve in the browser. Never ask for a token.
2. `npx @zarpa/cli link --dry-run --json`: show the person the plan (framework, static or server, config edits, variables). With consent, run `npx @zarpa/cli link` (add `--yes` only if the person agreed to the edits).
3. Variables: `npx @zarpa/cli env list --json`. Missing secrets are set by the person with `npx @zarpa/cli env set NAME` in their own terminal (or the console). Generated and derived values (`generate`, `from`, `sameAs`) are filled by deploy.
   Internal secrets (session, signing, the app's own key): generate them, never invent or type one: `npx @zarpa/cli env generate NAME --kind hex:32` (`--kind apikey --scopes documents.read` for the app's key, fewest scopes), or MCP `secret op=generate`. Only third-party keys (Stripe, Google...) need the person. Regenerating (`--overwrite`) needs the person's approval. See `references/variables-and-secrets.md`.
4. `npx @zarpa/cli deploy --schema --functions --site` (only the parts that exist). It prints the site address and the preview address.
5. On failure, read the `Fix:` line or the `fix` object and do what its `kind` says; see `references/errors.md`. Do not guess when there is no fix: read the build log tail it printed.
6. `npx @zarpa/cli doctor --json` and report findings.
7. Before a launch or after a deploy that prints large images, video files or a warning line: `npx @zarpa/cli usage` and `references/traffic.md`. A `403 project_limit_exceeded` with `limit` or a paused site is a plan limit: tell the person the renewal date and that the owner can upgrade; never retry in a loop.
8. Own domain: `npx @zarpa/cli domains add <domain> --json`, give the person the DNS records it prints, then `npx @zarpa/cli domains verify <domain>` once they are set (exit 1 until verified). See `references/sites.md`. Many names (an app's customers): `npx @zarpa/cli domains add --file <path>`; see `references/saas-domains.md`.
9. Publish on every push: the person connects the GitHub account once in the console; then `npx @zarpa/cli github connect --json` from the app folder (with an agent token it waits for approval: report the approval id). See `references/github.md`.

## Rules

- Never pass a secret as an argument, never print one, never write one into a file of the repository.
- Code is uploaded without `.git`, `node_modules`, `.env*` and other secret files; a key in any uploaded file blocks the upload. Remove it and revoke it; never bypass the scan.
- Next.js with a server needs `output: 'standalone'`; SvelteKit needs `@sveltejs/adapter-node`; any Node server must listen on `process.env.PORT`.
- `NODE_OPTIONS` is a site variable only as a public `--max-old-space-size=<MB>` (256 to 4096); functions cannot set it.
- Deletes (removing a verified custom domain too), new web platforms and sensitive function scopes, and restores, made with an agent token wait for an owner or admin: report the approval id and continue with other work.
- Prefer `--preview` for risky changes; `npx @zarpa/cli site rollback` undoes a bad release instantly.
- Never pass `--yes` on behalf of a person for anything destructive.

## Reference

- `references/quickstart.md`: the shortest path and the agent rules
- `references/deploy.md`: login, link, deploy, previews, rollback, downloads, schema changes, CI, exit codes
- `references/sites.md`: static vs server apps, frameworks, start commands, build memory, custom domains, limits
- `references/github.md`: deploy from GitHub on every push, pull request previews
- `references/saas-domains.md`: an app's customers' domains: bulk add, wildcards, events, host to tenant
- `references/functions.md`: function deploys, scopes, events, cron
- `references/variables-and-secrets.md`: declaring variables, setting secrets safely, build vs runtime
- `references/zarpa-json.md`: the manifest
- `references/approvals.md`: what waits for a person and how to continue
- `references/doctor.md`: findings and fixes
- `references/errors.md`: every fix id
- `references/restore.md`: snapshots, restore, undo
- `references/privacy.md`: answering users' requests for their data or deletion
- `references/limits-and-plans.md`: limits and the errors at a limit
- `references/traffic.md`: keeping traffic low, the month's usage, what stops at a limit
- `references/agents.md`: the MCP server, tools and client setup
