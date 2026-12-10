# Realtime

`GET /v1/realtime?project=<id>` is the realtime WebSocket; `client.subscribe` in `@zarpa/sdk` connects to it. For chat, presence, cursors and games use [rooms](rooms.md).

```ts
import { Client } from '@zarpa/sdk';
const client = new Client().setEndpoint(endpoint).setProject(projectId);
const unsubscribe = client.subscribe(
  'databases.main.collections.messages.documents',
  (event) => { /* event.events, event.payload */ },
);
```

## Channels

Events exist for documents and rows:

- `documents`, `databases.<db>.collections.<c>.documents`, `databases.<db>.collections.<c>.documents.<id>`
- `rows`, `databases.<db>.tables.<t>.rows[.<id>]`, `tablesdb.<db>.tables.<t>.rows[.<id>]`
- each optionally ending in `.create`, `.update`, `.upsert` or `.delete`

`account`, `files`, `buckets.<id>.files`, `teams`, `memberships`, `executions` and `functions.<id>` accept subscriptions but deliver no events yet.

A subscriber only receives documents it may read; permission and membership changes apply before the next event. Payloads carry both `$collectionId` and `$tableId`.

## Credentials

The user's session (cookie or the SDK's fallback), or a JWT (`client.setJWT`). An API key cannot open a realtime connection: realtime is for end users. An `Origin` must be a web platform of the project (the project's own site hosts and `localhost` count). With `requireClientKey` on, `client.subscribe` cannot send the publishable key and is refused ([keys](keys.md)).

## Delivery

- Nothing is replayed: after a reconnect, list again what the page shows. The SDKs reconnect after close codes 1001 and 1013 and stop after 1008.
- A burst of writes to one document may arrive as its latest state only.
- A payload over 512 KiB arrives without its body and with `$zarpaTruncated: true`: fetch the document.
- No ordering guarantee between events of different documents.

## Limits

| Limit | Value |
| --- | --- |
| Subscriptions, channels, queries per connection | 100 each |
| Inbound frames | 20 per second, burst 40 |
| Idle connection | closed after 75 s without an inbound frame (the SDK pings) |
| Open connections per user and project | 32 |
| Open connections per project | per plan (`rt_connections`) |
| Messages per month | per plan (`rt_messages_month`); over it the connections close with 1008 |

Every event frame written to a client is one billable message; connection time is counted in minutes. Inbound frames are never billed.
