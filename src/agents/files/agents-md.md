<!-- zarpa:start -->
## Zarpa

This project runs on Zarpa, a backend and hosting platform (the Zarpa API at `https://api.zarpa.run/v1`). The manifest is `zarpa.json`; JavaScript and TypeScript code uses `@zarpa/sdk` (browsers) and `@zarpa/sdk/server` (servers).

Commands:

- `npx @zarpa/cli login`: browser approval; the person checks the code. Never ask for a token.
- `npx @zarpa/cli link --dry-run --json`: detect the app and plan config edits; run without `--dry-run` once the person agrees.
- `npx @zarpa/cli deploy --schema --functions --site`: apply the schema (additive), deploy functions and the site; prints the URLs.
- `npx @zarpa/cli env list`: variable names and which are missing. The person sets secrets with `npx @zarpa/cli env set NAME`.
- `npx @zarpa/cli doctor --json`: security findings; fix critical and high ones.

Rules:

1. Secret keys (`zk_`) stay on servers. Browsers use user sessions and the publishable key (`zpk_`). Never put a secret in `NEXT_PUBLIC_*`, `VITE_*` or `PUBLIC_*`.
2. Never ask for a secret in chat, pass one as an argument or print one.
3. No write permissions for `any` or `guests`; `read("any")` only for public data; tenant data uses team permissions.
4. Deletes (a live custom domain's removal too), new web platforms, sensitive function scopes and user credential changes wait for an owner's approval: report the approval id, do not retry.
5. On an error, follow its fix (`Fix:` line or the `fix` object) before trying anything else.

More: the `zarpa`, `zarpa-deploy` and `zarpa-migrate` skills, and the MCP server (`npx @zarpa/cli mcp`).
<!-- zarpa:end -->
