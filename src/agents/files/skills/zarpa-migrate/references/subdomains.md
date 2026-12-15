# Chosen subdomains

Every site always has a default host, `<slug>-<6 random>.onzarpa.com`, kept for good. A site may also hold **one** chosen label, `<label>.onzarpa.com`, which serves the same deployments.

## Label rules

- 3 to 40 characters of `a-z`, `0-9` and `-`, ASCII only. Case is folded to lowercase.
- No leading or trailing hyphen, and no `--` at characters 3 and 4.
- Not the shape of a default host: a final `-` followed by exactly six characters of `a-z` or `2-7`. `shop-k3j7xq` is refused; `shop42` is fine.
- Reserved words and brands are refused by the engine (`409 domain_already_exists`).
- A label that is given up or renamed away is held for 30 days for the same organization.

## Choosing it

- **zarpa.json**: `"subdomain": "shop42"` inside `site`. `npx @zarpa/cli deploy --site` sets it when it differs from the site's current label, after the upload, and prints the new URL. Omitting the field leaves the label alone; removing it never releases the label.
- **CLI**: `npx @zarpa/cli site subdomain` shows the status. `site subdomain <label>` chooses. `site subdomain --check <label>` exits 1 when the label is not free. `site subdomain --release` gives it up. `--json` prints the engine's object.
- **REST** (scope `sites.write`; an agent token also needs `write`):
  - `GET /v1/sites/{siteId}/subdomain`
  - `GET /v1/sites/{siteId}/subdomain/availability?label=x`
  - `PUT /v1/sites/{siteId}/subdomain` with `{"label": "x"}`
  - `DELETE /v1/sites/{siteId}/subdomain`
- **MCP**: `site op=subdomain id=<site> domain=<label>` chooses; `domain=""` releases (write scope).
- A preview deploy (`--preview`) never changes the label.

## Errors

- `400 domain_invalid`: the label breaks the rules above.
- `409 domain_already_exists`: reserved, taken or held. The message says which.
- `403 project_limit_exceeded`: a plan limit. The answer carries `limit` and a `fix`.
- With `--json`, errors print `{"error": {type, message, fix?, limit?}}`.

## Status

The status object is `{siteId, label, host, url, defaultHost, defaultUrl, renames, organization, holdDays}`. `label`, `host` and `url` are `null` until a label is chosen. `renames` is `{limit, used, remaining, windowDays, resetsAt}`; `organization` is `{used, limit}`.

## Limits

| Plan | `site_subdomains` (per organization) | `site_subdomain_renames` (per site, 30 days) |
|---|---|---|
| Free | 2 | 1 |
| Pro | 10 | 3 |
| Scale | 50 | 10 |
| Team | 100 | 10 |

The first choice is free; only changes count. Staff can raise either per organization.
