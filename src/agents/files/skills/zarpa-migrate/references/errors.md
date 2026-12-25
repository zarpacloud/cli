# Errors and fixes

Engine errors keep Appwrite's body `{message, code, type, version}` and may add `fix`: `{id, kind, summary, command?, file?, names?, url?, approvalId?, retryAfter?}`. Failed deployments carry `errorClass` and `fix`; CLI errors print a `Fix:` line and, with `--json`, `{"error": {"type", "message", "fix"}}`. `kind` says what to do: `run` (a command), `edit_file`, `set_variable`, `wait_approval`, `console`, `upgrade_plan`, `retry_after`, `relogin`.

## Common error types

| Type | Status | Usual cause |
| --- | --- | --- |
| `general_unauthorized_scope` | 401 | the key lacks a scope; users and guests never hold schema or admin scopes |
| `user_unauthorized` | 401 | permissions deny it, an unknown or expired key, or a hidden attribute was written |
| `general_unknown_origin` | 403 | the browser origin is not a platform of the project |
| `general_key_browser_forbidden` | 403 | a secret key used from a browser |
| `general_client_key_required` / `general_client_key_invalid` | 401 | publishable key missing, wrong, or sent in the wrong header |
| `approval_required` | 202 | an agent's operation waits for a person |
| `project_limit_exceeded` | 403 | a plan limit |
| `general_rate_limit_exceeded` | 429 | too many requests; honour `Retry-After` |
| `general_service_disabled` | 403 | the feature is off for this plan or server |
| `general_resource_blocked` | 403 | the project is suspended |
| `general_not_implemented` | 501 | an Appwrite route Zarpa does not serve ([compat](compat.md)) |
| `deployment_blocked_secret` | 400 | a live key or agent token inside a site's public files |

## next_standalone

Kind `edit_file`. A Next.js app with a server has no `.next/standalone/server.js`. Add `output: 'standalone'` to `next.config.*` and deploy again.

## next_export

Kind `edit_file`. A static Next.js site has no `out/`. Add `output: 'export'` to `next.config.*`, or deploy with `"adapter": "ssr"`.

## next_images_unoptimized

Kind `edit_file`. A static export cannot optimize images: set `images: { unoptimized: true }` in `next.config.*`.

## sveltekit_adapter_node

Kind `edit_file`. A SvelteKit app with a server needs `@sveltejs/adapter-node` in `svelte.config.*` (not adapter-auto, Vercel, Netlify or Cloudflare).

## astro_adapter_node

Kind `edit_file`. An Astro server build needs `@astrojs/node` with `mode: 'standalone'` in `astro.config.*`.

## env_port

Kind `edit_file`. The server listens on a fixed port. Listen on `process.env.PORT`.

## add_serve_package

Kind `edit_file`. The start command needs a package that is not a dependency (such as `@react-router/serve`): add it to `dependencies`.

## build_disk_full

Kind `edit_file`. The build ran out of disk (`ENOSPC`); the build folder lives in memory. Install with `npm ci`, keep build tools in `devDependencies`, check `outputDirectory`, or build locally and upload with `--prebuilt` (static sites).

## build_out_of_memory

Kind `set_variable`. The build was killed (exit 137 or a heap error). Cap the bundler's heap in the build command, `"buildCommand": "NODE_OPTIONS=--max-old-space-size=1536 npm run build"` (or the public site variable `NODE_OPTIONS` with only `--max-old-space-size=<MB>`, 256 to 4096), use one build worker, or build locally.

## build_tmp_noexec

Kind `set_variable`. A native build tool tried to run from `/tmp`, which is `noexec`. Set the non-secret site variable `SWC_NATIVE_BINDING_CACHE=/code/.swc-cache` and deploy again.

## server_bundle_too_large

Kind `edit_file`. The server bundle is over 256 MiB or the plan's size. Ship only what the server needs: `output: 'standalone'` for Next.js, build tools in `devDependencies`.

## app_not_listening

Kind `edit_file`. The app never opened its port within 18 s. Listen on `process.env.PORT` and start faster (no work before `listen`).

## start_command_missing

Kind `edit_file`. A Node app has no start command: add a `start` script to `package.json` or `startCommand` to the site in `zarpa.json`.

## plan_without_functions

Kind `upgrade_plan`. The plan has no functions, so no functions and no apps with a server. Upgrade, or publish the app as a static site.

## variables_missing

Kind `set_variable`. Required variables (named in `names`) have no value. The person sets each with `npx @zarpa/cli env set NAME`; then deploy again.

## runtime_unsupported

Kind `edit_file`. The runtime is not served. Use `node-22`, `bun-1.5`, `bun-1.4` or `bun-1.4-browser` (`bun-1.3` still runs); sites run Node or Bun.

## platform_pending_approval

Kind `wait_approval`. The origin is a platform an agent asked to add; an owner or admin must approve it in the console. Wait, then retry.

## unknown_origin

Kind `console`. The browser origin is not a platform of the project. Add it to `platforms` in `zarpa.json` (then `deploy --schema`) or in the console's Platforms page.

## secret_key_in_browser

Kind `console`. A `zk_` key was used from a browser. Use the publishable key (`zpk_`) or a user session there, and move the call to your server.

## client_key_required

Kind `set_variable`. The project requires a publishable key: send the `zpk_` key from the app's public config as `X-Zarpa-Client-Key`.

## scope_missing

Kind `console`. The key or login lacks the scope named in the message. Keys: a key's permissions never change, so create another key with the ones it needs. Agents: sign in again asking for it.

## approval_required

Kind `wait_approval`. An owner or admin must approve the operation (`approvalId`) in the console; it runs once approved. Do not repeat the request ([approvals](approvals.md)).

## token_expired

Kind `relogin`. The login expired or was revoked: run `npx @zarpa/cli login`.

## device_code_expired

Kind `relogin`. The sign-in code expired before approval: run `npx @zarpa/cli login` again.

## device_access_denied

Kind `relogin`. The sign-in was denied in the browser. Start again only if the person wants to.

## project_not_linked

Kind `run`. The folder is not linked to a project: run `npx @zarpa/cli link`.

## project_out_of_reach

Kind `relogin`. The login cannot reach that project: sign in again for it.

## project_create_forbidden

Kind `console`. Creating a project needs the owner or admin role: ask one to create it, then link it.

## choose_project

Kind `run`. Name the project to link with `--project <id>`, or create one with `--new <name>`.

## choose_root

Kind `run`. The folder holds several apps: name the app folder with `--root`.

## nothing_to_deploy

Kind `edit_file`. No app was found: add a `package.json` or an `index.html`, or name the folder with `--root`.

## choose_site

Kind `run`. The project has several sites: name the one the domain is for with `--site <id>`.

## site_missing

Kind `run`. The project has no site yet: deploy one with `npx @zarpa/cli deploy --site`, then connect the domain.

## domain_check_name

Kind `run`. Use a domain you own (`app.example.com`): not an IP address, a wildcard, a bare suffix or a Zarpa address.

## domain_list

Kind `run`. The domain is not connected to this project, or is already connected (here, or to a project that verified it first): see `npx @zarpa/cli domains list`.

## schema_destructive_change

Kind `run`. The change removes data or changes a type. Review it with `npx @zarpa/cli schema diff`, then `npx @zarpa/cli schema prune` (which asks for approval); for a type change add a new attribute and backfill.

## rate_limited

Kind `retry_after`. Too many requests: wait `retryAfter` seconds, then retry.

## limit_exceeded

Kind `upgrade_plan`. The project reached a plan limit. Upgrade or free some room.

## always_on_needs_paid_plan

Kind `upgrade_plan`. Always-on apps are part of the paid plans, not available on Free or during the free trial. The owner picks a plan in Billing; then ask again ([quickstart](quickstart.md#choosing-how-a-site-runs)).

## traffic_limit_reached

Kind `upgrade_plan`. The organization used its monthly traffic: API reads, files, video and site pages stop (`403`, or a `503` paused page on sites) until `limit.resetsAt` (the 1st, 00:00 UTC). The owner upgrades the plan to continue now. Then cut waste: see [traffic](traffic.md).

## requests_limit_reached

Kind `upgrade_plan`. The organization used its monthly requests. Same stop and renewal as traffic. Batch calls, cache lists in the app, stop polling (use realtime on narrow channels), or upgrade.

## compute_limit_reached

Kind `upgrade_plan`. The organization used its monthly compute, shared by functions, apps with a server and live rooms: they stop until `limit.resetsAt`; the database API, files, static sites and sign-in go on. Raise the spending limit or upgrade, and they come back by themselves. To spend less: less memory per app or function, always-on only where it is needed.

## users_limit_reached

Kind `upgrade_plan`. Monthly active users reached the plan's limit: new users (sign-up, first sign-in of the month, anonymous, OAuth) are refused; users already active this month keep working. Upgrade, or wait for the renewal.

## storage_limit_reached

Kind `upgrade_plan`. File or database storage of the organization is full (`limit.key` says which): uploads, or database writes, are refused; reads and deletes work. Delete files or data, or upgrade. Storage does not renew monthly.

## spend_cap_reached

Kind `console`. The spending limit the owner set for this month was reached; resources above the plan's quota stop. The owner raises it in the console's Billing to continue at once.

## client_traffic_share

Kind `retry_after`. This visitor's address used its daily share of the project's traffic; other visitors are not affected. Wait `Retry-After` (the next UTC day). If many real users share one address (an office network), the owner raises or turns off the share in the console's traffic settings.

## signed_link_required

Kind `edit_file`. The bucket serves files only through signed links. Create one on your server with `files.signedUrl` from `@zarpa/sdk/server` (key with `tokens.write`) and use that URL; links expire.

## traffic_protected

Kind `console`. The emergency traffic brake is on for this project: lift it in the console's Traffic page (or send protected: false) before loosening its protection.

## code_needs_paid_plan

Kind `upgrade_plan`. Functions, apps with a server and sites built on Zarpa's servers need a paid plan. That includes a static site with install or build commands, the usual case of a repository linked from GitHub. The owner picks a plan in Billing. Without one, build the site on your computer and `npx @zarpa/cli deploy` the output, or link the repository with the built folder as its root and no commands.

## builds_limit_reached

Kind `upgrade_plan`. The organization used today's builds. They renew at midnight UTC; upgrade the plan to build more today.

## project_under_review

Kind `console`. This project's code is paused while we review unusual activity; its data and static sites stay available. See the project in the console or write to support.

## file_scan_pending

Kind `retry_after`. The file is still being checked for viruses; try again in a moment.

## file_infected

Kind `edit_file`. The file contains malware and was not kept. Upload a clean copy.

## file_scan_unavailable

Kind `retry_after`. Files cannot be checked for viruses right now, so this one was not accepted yet; try again in a few minutes.

## file_unscannable

Kind `upgrade_plan`. This file cannot be fully checked for viruses (too large or too deeply packed), and the free plan keeps only checked files. Upgrade the plan, then upload it again.

## captcha_required

Kind `console`. Complete the quick human check on the sign-up page, then try again.

## github_app_not_installed

Kind `console`. The GitHub account that owns the repository is not connected to this organization. A person (owner or admin) installs the Zarpa app on it from the console's organization settings, then links again ([connect the account](github.md#connect-the-account)).

## github_repo_not_granted

Kind `console`. The Zarpa app cannot reach this repository. On GitHub, add the repository to the app, then link again: for a personal account, Settings → Applications → Installed GitHub Apps → Zarpa → Configure; for an organization, the organization's Settings → GitHub Apps → Zarpa → Configure.

## github_disconnected

Kind `console`. The app was uninstalled or suspended, the repository was taken away from it, or the account was removed from the organization. What is published stays online; give access again and link again to keep publishing.

## github_source_too_large

Kind `edit_file`. The repository archive is over 60 MB, holds too much once unpacked (over 100 000 entries or 1 GiB), or its root folder is over an upload's limits (30 000 000 bytes compressed, 20 000 files). Choose a smaller root folder or remove heavy files (build outputs, media) from the repository.

## github_scopes_changed

Kind `console`. The function now asks for scopes it did not have when its repository was linked, so pushes build but do not go live. A person who holds every scope of the function links the repository again (the function's Git tab, or `npx @zarpa/cli github connect --function <id>`); the next push publishes.

## github_root_missing

Kind `edit_file`. The root folder does not exist in this commit. Fix it in the site's Git tab or with `npx @zarpa/cli github connect --root <folder>`.

## domain_not_verified

Kind `console`. Publish the wildcard domain's DNS records and verify it, then register its host names.

## message_body_gone

Kind `console`. This message's content is no longer kept, so it cannot be resent. Send it as a new message, or keep messages longer in the project's messaging settings.

## text_daily_cap_reached

Kind `console`. The project reached today's limit for this channel, which protects your provider balance. Sending resumes tomorrow (UTC), or raise the daily limit in the messaging settings.

## whatsapp_window_closed

Kind `edit_file`. This number has not written to you in the last 24 hours, so WhatsApp only accepts an approved template: send a template message instead.

## text_not_in_plan

Kind `upgrade_plan`. SMS and WhatsApp need a paid plan: start the free trial or upgrade in Billing.

## reauth_required

Kind `relogin`. To protect the account, sign in again (or send the password) and repeat the request within a few minutes.

## account_deletion_pending

Kind `console`. This account is scheduled for deletion. Restore it before the date shown to keep using it.

## org_deletion_scheduled

Kind `console`. This organization is scheduled for deletion and its projects are paused. An owner can restore it in the console before the date shown.

## sole_owner_transfer_first

Kind `console`. You are the only owner of an organization that has other members: make another member an owner before deleting your account.

## message_retry_open

Kind `console`. This message is already being sent again. Wait until that send finishes (its state shows in Messages), then resend it if you still need to.

## text_paused

Kind `console`. Sending on this channel paused itself because many messages failed or recipients opted out, which protects your provider account. An owner or a billing member checks why and lifts the pause in the console.

## environment_key_mismatch

Kind `set_variable`. This key belongs to another environment of the project: send the header `X-Zarpa-Environment` with the environment in `names`, or use a key of this environment.

## plan_required

Kind `upgrade_plan`. This organization has no plan: choose one in Billing. Its projects and data are kept and work again once it has a plan.
