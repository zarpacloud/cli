# Domains for multi-tenant apps

For an app that gives each customer its own address: the backend connects the names, Zarpa proves and serves them and says when each works.

## Pick the shape

| Customers get | Do | Their DNS |
| --- | --- | --- |
| `tienda1.miapp.store` | connect `*.miapp.store` once | nothing |
| `tienda.cliente.com` | add each name | 1 CNAME |
| a CNAME to your brand | add `sites.miapp.com` with `isTarget`, then each name | 1 CNAME to your name |
| `cliente.com` (root) | add it | TXT + A/AAAA (or ALIAS) |

A wildcard takes two CNAMEs, `*.<parent>` and `_acme-challenge.<parent>` (one certificate for every name, minutes after it verifies; `acme_missing` until then). An exact name wins over the wildcard; `www.x.com` and `x.com` are two names. `strict: true` never accepts the brand target as proof: use it for a name that moves between customers. Limits: `custom_domains` counts every name, `wildcard_domains` and `wildcard_hosts_day` ([limits](limits-and-plans.md)).

## Connect

Server code with a project API key holding only `domains.write` (it reads them too, and cannot deploy or delete the site; an app's server key cannot hold it):

```ts
import { createServerClient, domains, readServerConfig } from '@zarpa/sdk/server';
const api = domains(createServerClient(readServerConfig({ ...process.env, SERVER_API_KEY: process.env.DOMAINS_API_KEY })));
const d = await api.add(siteId, 'tienda.cliente.com'); // show d.records
const results = await api.addMany(siteId, names); // 100 per request, one result per name
```

```sh
curl -X POST https://api.zarpa.run/v1/sites/$SITE/domains/bulk -H "X-Zarpa-Project: $PROJECT" \
  -H "X-Zarpa-Key: $KEY" -H 'content-type: application/json' -d '{"domains":["a.com",{"domain":"b.com","strict":true}]}'
npx @zarpa/cli domains add --file dominios.txt --site web
```

The `X-Appwrite-Project` and `X-Appwrite-Key` header names also work.

Show the customer `records`, and `alternativeRecords` when their DNS flattens or proxies CNAMEs. Each result is `created`, `exists`, `invalid`, `limit` or `error`; the CLI exits 1 on the last three. `GET /v1/domains?siteId=&status=&search=&wildcard=&limit=&cursor=` pages (`{total, domains, nextCursor}`, 500 at most).

## Know when it works

- A function with `"events": ["sites.*.domains.*"]` receives the domain plus `event` (`domain.created`, `.verified`, `.failing`, `.failed`, `.removed`) and `eventId`. One event may arrive twice: keep the last `eventId` and skip any at or below it.
- No functions: `GET /v1/domains/events?after=<id>` (`domains.read`) or `npx @zarpa/cli domains events --after <id>`; keep the last `$id`. Events are kept 30 days.
- Live screens: the function writes the status on the customer's document; the dashboard subscribes to it.

## Tenants under a wildcard

A name new to Zarpa spends half the day's `wildcard_hosts_day` (then `429`); a known one always passes. Register each tenant on creation: `POST /v1/domains/<wildcard $id>/hosts` `{"names": [...]}` (100 a call, the whole budget, never evicted; `409 domain_not_verified` until the wildcard verifies); `DELETE …/hosts/<host>` on deletion. Otherwise a live 2xx/3xx with the header `Zarpa-Host-Known: 1` teaches it, but a store served only from the SSR cache is forgotten after 30 days.

## Which customer is this request for

```ts
import { tenants } from '@zarpa/sdk/server';
const resolver = tenants.createResolver({ appHosts: ['app.miapp.com'], baseDomains: ['miapp.store'],
  lookup: (h) => (h.kind === 'subdomain' ? bySlug(h.label) : byDomain(h.host)) });
const r = await resolver.resolve(request); // null: answer 404
```

`byDomain` returns the customer only when the domain is theirs and verified (from the events), never on the name alone. The resolver reads only `Host` (never `X-Forwarded-Host`) and caches answers a minute. Under a wildcard every name keeps its own cookies: the engine drops cookies set for the parent.

## From Cloudflare for SaaS

| Today | On Zarpa |
| --- | --- |
| create a custom hostname and route it | `domains.add`: routing is automatic |
| fallback origin `sites.miapp.com` | add it with `isTarget`: customers' CNAMEs stay |
| poll the hostname status | the `domain.verified` event |
| `pending` / `active` | `pending` / `verified`; `failed` with `reason` |

Cut-over: deploy the app, add the brand target (`npx @zarpa/cli domains add sites.miapp.com --target`, DNS only, not proxied), add today's names with `--file`, then delete the custom hostnames. Root domains behind the proxy need TXT plus A/AAAA.
