# Limits and plans

Plans set limits per organization or project. Read the current values in the console rather than hard-coding them. A plan key that is missing means the feature is off.

## What plans limit

- Projects per organization, requests per minute, monthly traffic (egress) and monthly requests, database and file storage, monthly active users, the largest `limit()` per list.
- Compute: one monthly pool of GB-hours for functions, apps with a server and game room workers: memory held or 4 × vCPU used, the larger. API CPU: vCPU-hours of the database.
- Functions: on or off, monthly executions, timeout, concurrent runs, deployments kept.
- Sites: number of sites, size per site, deployments kept; apps with a server need a plan with functions. Chosen subdomain labels per organization and renames per site in 30 days ([subdomains](subdomains.md)).
- Custom domains per project (`custom_domains`): Free 0, Pro 10, Team 50.
- Wildcard domains per project (`wildcard_domains`): Free 0, Pro 1, Team 5; new names under each wildcard per day (`wildcard_hosts_day`): Pro 1 000, Team 2 000 registered by API, half that for names first seen in traffic, then `429` for new names ([tenants](saas-domains.md#tenants-under-a-wildcard)).
- Realtime: open connections per project, messages per month; rooms: members per room, message size, frames per second, state size.
- Mail: recipients per hour.
- SMS and WhatsApp: recipients per day per channel (`sms_recipients_day`, `whatsapp_recipients_day`): Free 0, Pro 1 000, Team 10 000; internal and dedicated plans have no cap. Each project also sets its own daily cap under the plan's ([SMS and WhatsApp](text-messages.md)).
- Video: on or off, number of videos, source size and duration, highest resolution, encode minutes per month.
- Snapshots: Free 1 day, Pro 7, Team 14, Dedicated 30; restores are from snapshots.

## At a limit

| Answer | Means | Do |
| --- | --- | --- |
| `403 project_limit_exceeded` | a plan limit (projects, sites, functions, executions, storage...) | upgrade the plan or free room |
| `429 general_rate_limit_exceeded` | too many requests now; honour `Retry-After` | back off and retry |
| `403 general_service_disabled` | the feature is off on this plan or server | check the plan |
| realtime close `1008` | monthly messages reached, or a plan without realtime or rooms | upgrade |
| `503` paused page on a site or app | the organization's monthly traffic, requests or compute | upgrade, or wait for the renewal |

Monthly limits are the organization's, shared by its projects, and renew on the 1st at 00:00 UTC. A monthly stop answers `403 project_limit_exceeded` with `limit {key, scope, unit, used, cap, reason, resetsAt}` (`key`: `egress`, `requests`, `users`, `storage`, `database`, `compute`; `reason`: `plan` or `spend_cap`; `resetsAt` null for storage).

| Limit reached | Stops | Keeps working |
| --- | --- | --- |
| traffic or requests | every answer with a body for guests, users, project keys and app servers | the console, the CLI and deploys, `DELETE`, `HEAD`/`304`, the owner's sign-in, scheduled and event functions |
| compute | functions, apps with a server, game rooms | the database API, files, static sites, sign-in |
| API CPU | past 0.1 vCPU-hours in an hour, API calls (`429` until the next hour) | the console |
| active users | sign-in of users not active this month | users already active |
| file storage | uploads | reads and deletes |
| database storage | writes (read-only) | reads and deletes |
| spending limit | each raised resource goes back to the plan's quota | what is under it |

`npx @zarpa/cli usage` shows the month's use and the renewal date; at 80 % the console, the CLI and the MCP warn. See [traffic](traffic.md). Errors carry a `fix` ([errors](errors.md)).

## Fixed limits

| What | Limit |
| --- | --- |
| Function or site upload | 30 000 000 bytes (5 MiB chunks) |
| Function code unpacked | 256 MiB, 20 000 files |
| Site files | 20 000, no symlinks |
| App server bundle | 256 MiB |
| Function or app request and response body | 10 MiB |
| Function timeout setting | up to 900 s, capped by the plan |
| Synchronous execution wait | 30 s |
| App start (listen on `$PORT`) | 18 s |
| Build time | 900 s at most |
| Function variables | 512 per function, 1 MiB in all |
| Site build variables (non-secret) | 32 KiB |
| Agent token lifetime | 1–90 days |
| Runtime keys per agent token | 20 live |
| Room rules per project | 100 |
| Realtime subscriptions per connection | 100 |
| MCP calls per agent token | 120 per minute, 4 at once |
| Documents per list request | the plan's list limit; page with cursors |
