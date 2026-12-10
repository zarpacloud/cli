# Rooms

A room is a small live group: messages, presence and a small shared state with versions. It lives in memory while it has members; persist anything lasting in a collection.

## Rules first

Nobody can join a room until a rule covers it. A rule has an exact `id` or a prefix (`match-*`), `permissions` with only `read("role")` (join, receive, presence) and `update("role")` (send, write state), and optional `maxMembers`, `graceSeconds` (0–120, default 30) and `stateWriters` (`members` default, or `server`).

```json
"rooms": [{ "id": "board-*", "name": "Boards",
  "permissions": ["read(\"users\")", "update(\"users\")"], "graceSeconds": 30 }]
```

`npx @zarpa/cli deploy --schema` creates or updates rules (never deletes).
With a key holding `rooms.write`: `POST /v1/zarpa/rooms` `{roomId, name?, permissions, maxMembers?, stateWriters?, graceSeconds?}`; `GET`, `PUT`, `DELETE /v1/zarpa/rooms/<id>`. At most 100 rules per project. A private match: a function creates the rule `match-123` with `read("user:A")`, `update("user:A")`, `read("user:B")`, `update("user:B")`.

## Join from the browser

```ts
import { createBrowserClient, readPublicConfig, rooms, ZarpaRoomError } from '@zarpa/sdk';
const { client } = createBrowserClient(readPublicConfig({ /* NEXT_PUBLIC_ZARPA_* */ }));
const room = await rooms.join(client, 'board-42', { meta: { name: 'Ana' } });
room.on('message', (msg, from) => render(msg, from));
room.on('presence', (members) => renderPeople(members));
room.on('state', ({ data }) => renderBoard(data));
await room.send({ text: 'hi' });                                  // reliable, resolves on the ack
room.send({ x, y }, { volatile: true });                         // cursors: dropped for slow receivers
await room.setState({ turn: 'B' }, { ifVersion: room.state().version }); // compare-and-set
await room.leave();
```

The socket is `/v1/zarpa/rooms/ws?project=<id>` with the user's session or JWT (and `key=` when the app has a publishable key). The SDK reconnects with backoff and resumes the same member within the grace window; messages sent while away are not replayed.

## Server authority

A key or a function's own key with `rooms.write` (`rooms.read` to inspect) acts as the server: `GET /v1/zarpa/rooms/<id>/live`, `POST …/messages` `{data, to?}`, `PATCH …/state` `{set?, delete?, ifVersion?}`, `DELETE …/members/<memberId>` (kick: no rejoin for 60 s), `DELETE …/live` (close). In `@zarpa/sdk/server`: `rooms.server(client)`. With `stateWriters: "server"` only the server writes state; members still send.

## Errors

`4403` not allowed by the rule (or kicked), `4404` no rule covers the room, `4405` state is server-only, `4409` state version conflict (the newer state follows as an event), `4412` join first, `4413` too large, `4429` room full or rate exceeded, `1013` busy (retry), `1008` policy close (plan without rooms, session ended).

## Limits

Members per room, message size, frames per second and state size depend on the plan; presence `meta` 1 KiB; 10 rooms per connection; 256 state keys of at most 64 bytes. Every frame delivered to a member is one realtime message; acks, errors and pongs are free.
