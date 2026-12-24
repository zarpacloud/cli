# Traffic

Traffic (egress) is every byte the project sends: API answers, files, previews, site and app files, function answers, realtime frames and video. Requests count too. Monthly limits belong to the **organization**: every project shares them. They renew on the 1st at 00:00 UTC.

## Read the usage

- `npx @zarpa/cli usage` shows each monthly limit (traffic, requests, active users, file and database storage, function executions, realtime messages), the percent used and the renewal date; `--json` gives the engine's answer.
- Other `zarpa` commands print one line when something reaches 80 %.
- MCP: `usage op=now` (compact), `usage op=tips project=<id>` (the doctor's traffic findings); `projects op=list` carries `warn` at 80 %.
- Check it before a launch, a campaign or a big import, and after a sudden spike.

## Keep it low

- **Sites:** build with hashed file names (`app.3f2a1b9c.js`): those are cached for a year (`immutable`); other files 5 minutes. HTML is revalidated with `ETag` and answers `304` (no body).
- **Images:** never ship multi-megabyte photos. Resize to the displayed size and use WebP or AVIF, or keep them in a bucket and load `storage.getFilePreview({bucketId, fileId, width: 800, output: 'webp', quality: 75})`.
- **Video:** never serve a video as a plain file (a site file or a file view): every play downloads all of it. Use the video API and play the HLS master ([video](video.md)); players fetch only the quality that fits.
- **Database:** read only the fields you show (`Query.select([...])`), page with cursors (`Query.cursorAfter`), cache lists in the app instead of polling.
- **Realtime:** subscribe to narrow channels (one document or collection, not everything) and close subscriptions you no longer need.
- **Private media:** share with signed links that expire ([files](files.md)), never a public bucket for private files.
- `npx @zarpa/cli deploy --site` prints what the site weighs, its five largest files, and images over 500 KB, video files and source maps to fix; `npx @zarpa/cli doctor` reports the same, plus `traffic_near_limit` and unhashed assets on the deployed site.

## At the limit

| Where | Answer |
| --- | --- |
| API, files, video | `403 project_limit_exceeded` with `limit {key, used, cap, reason, resetsAt}` and `fix` |
| Site or app page | `503` "This site is paused" page with `Retry-After`; assets get a one-line `503` |
| Realtime | the connection closes with `1008` (do not reconnect in a loop) |
| Uploads at full storage | `403` with `limit.key = "storage"` |

`limit.reason` is `plan` (the plan's quota) or `spend_cap` (the spending limit the owner set). The console, the CLI, deploys, `DELETE` requests and the owner's sign-in keep working during a stop, so you can always inspect and fix. Project keys and app servers are stopped like everyone else.

Video players: a `403` on a manifest or segment means stop and do not retry; a `429` means wait `Retry-After`.

## How to fix

1. `npx @zarpa/cli usage` (or `usage op=now`): which resource, how much, when it renews.
2. Fix what wastes it (`npx @zarpa/cli doctor`, the list above), redeploy.
3. To continue now: the owner upgrades the plan, or raises the spending limit in Billing (`spend_cap_reached`). It resumes within seconds; otherwise it resumes at the renewal.

Fix ids: [traffic_limit_reached](errors.md#traffic_limit_reached), [requests_limit_reached](errors.md#requests_limit_reached), [compute_limit_reached](errors.md#compute_limit_reached), [users_limit_reached](errors.md#users_limit_reached), [storage_limit_reached](errors.md#storage_limit_reached), [spend_cap_reached](errors.md#spend_cap_reached), [client_traffic_share](errors.md#client_traffic_share), [signed_link_required](errors.md#signed_link_required).
