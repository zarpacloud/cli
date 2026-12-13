# Doctor

```sh
npx @zarpa/cli doctor [--json] [--project <id>]
```

It combines the engine's checks of the project with a local scan for keys in the folder and the built bundle. Exit 1 when a finding is critical or high. `deploy --schema` runs it after applying the schema. The MCP `doctor` tool gives the same findings. A finding is `{id, key, severity, target, message, fix}`; `key` (`<id>:<target>`) is stable across runs.
`npx @zarpa/cli doctor --compat` is a different scan: see [compat](compat.md).

## Findings

| Id | Severity | Means | Fix |
| --- | --- | --- | --- |
| `collection_public_read_pii` | critical (read) / high (write) | `any`/`guests` reach a collection with personal-data attributes (email, phone, address, password, token...) | remove the public access, or hide those attributes with column rules |
| `collection_public_write` | high | `any`/`guests` may write | write through your server with a key |
| `attr_pii_public` | high | a personal-data attribute every signed-in user can read | column rule, or narrower read |
| `collection_tenant_without_team_permission` | high | a collection with `orgId`/`teamId`/`tenantId` is readable by everyone or every signed-in user | document permissions per team ([permissions](permissions.md)) |
| `bucket_public_sensitive` | high | a public bucket holds files that look private | move them to a private bucket; share with file tokens or signed links |
| `file_token_no_expiry` | medium | file tokens without expiry on a private bucket | set an expiry, or use signed links |
| `function_execute_any` | high | `any`/`guests` may run a function that holds write scopes | narrow `execute` or the scopes |
| `function_cleanup_failed` | medium | a deleted function's cleanup keeps failing | contact support |
| `key_overbroad` | high | a live key with 10 or more scopes, or one that never expires | a key with only the scopes that server uses and an expiry, then delete this one |
| `key_browser_usable` | medium | a secret key usable from browsers (`browser`/`any` context) | set it to `server`; use `zpk_` in apps |
| `key_unused_90d` | medium | a key unused for 90 days | delete it |
| `users_read_on_app_server` | medium | a site variable holds a key with `users.read` | mint the app's key with `users.status.read` |
| `cors_no_platforms` | medium | no web platform: browser calls will fail | add the site's domain as a platform |
| `platform_wildcard_broad` | high | a web platform wildcard over a public suffix or shared hosting domain (`*.vercel.app`) | exact hosts, or `*.yourdomain.com` |
| `traffic_near_limit` | medium (never blocks a deploy) | the organization is at 80 % or more of a monthly limit | `npx @zarpa/cli usage`; cut waste ([traffic](traffic.md)) or upgrade |
| `site_assets_unhashed` | medium | JS or CSS without a content hash in the active site: cached only 5 minutes | build with hashed names |
| `site_large_images` | medium | images over 500 KB in a site (also the local build) | resize, WebP or AVIF, or bucket previews |
| `video_served_as_file` | medium | a video served as a plain file (in a site, or over 20 MB in a bucket without a video) | the video API and HLS |
| `site_sourcemaps_public` | low | `.map` files published with a site | turn them off in the production build |
| repo or bundle key | critical | a `zk_`/`zat_` key in a tracked file or the built output | remove it, revoke it in the console, make a new one, keep it in server variables |

Project keys calling the doctor see only the findings their scopes cover (collections, buckets, functions).

## Agent workflow

1. Run `npx @zarpa/cli doctor --json` after schema or permission changes.
2. Fix critical and high findings first; show the person the medium ones.
3. Never "fix" a finding by granting broader permissions or turning a check off.
