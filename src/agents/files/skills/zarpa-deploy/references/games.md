# Games by genre

A game room is a rule with `worker` ([rooms](rooms.md#game-rooms-matchmaking-and-leaderboards), [zarpa.json](zarpa-json.md#rooms-matchmaking-leaderboards-and-platforms)). The worker (`defineGame` from `@zarpa/sdk/game`) owns the game; players send intents with `match.input()` and see only what the engine lets through. Keep the rule's `inputSchema` equal to the worker's `inputs` (exposed as `inputSchema`).

## Turn-based and card games

Chess, cards, board games: a low `tickHz`, `maxMembers` = seats, `ticketRequired: true`.

- Players arrive from a queue (`game.queue(client, 'duel').promise` gives `{ room, ticket }`) or with a ticket from your server: `issueRoomTicket(admin, roomId, { userId, grant: { seat: 1 } })`. Read the seat from `player.ticket` (trusted), never `player.meta`.
- Hidden cards: `ctx.entity(player.memberId).set({ owner: player.memberId, private: { hand }, public: { cards: hand.length } })`. The deck stays in `ctx.state`, never sent.
- The worker checks the turn and the move. Refuse only to that player: `ctx.send({ refused: 'not your turn' }, { to: player.memberId })`. Give string fields an `enum`.
- At the end: `ctx.score('wins', userId, 1)` on a `sum` board, then `ctx.close()`. For rated play, write the rating to a `latest` board the queue names as `skillLeaderboard`.

## Real-time games

.io games, shooters, lane battles:

- `tickHz` 20 (up to 60), a lower `sendHz` to save traffic. With `aoiRadius`, each player owns one `observer: true` entity and receives only entities within the radius, plus those without `x`/`y`.
- Inputs are intents (a direction, a target). `move: { x, y, maxSpeed }` makes the engine refuse faster moves; `cooldownMs` limits how often a kind is accepted. A refused input never reaches the worker; the client gets `rejected` (`4422`).
- The worker decides positions, hits and damage, with `validate.speed`, `validate.clampStep` and `validate.cooldown(ms)` for rules the engine cannot know. Never apply a position or a hit as the client sent it.
- Prediction: `game.join(client, room, { ticket, predict })`, render `match.predicted()`, undo in `rejected`. `paused`: the worker is slow or restarting.

## Persistent worlds and RPGs

- Worker memory does not last. When the worker restarts (a deployment, a crash) its rooms pause; back within 30 s, `onCreate` and `onJoin` run again, so `ctx.state` starts over; later the room closes.
- Keep characters and progress in collections your server writes; pass what a match needs in the ticket `grant` (at most 1 KiB).
- Leaderboards: `sort` `desc` | `asc`, `operator` `best` | `latest` | `sum`, `reset` `never` | `daily` | `weekly` | `monthly` (UTC; 12 seasons kept). Read with `game.leaderboard(client, board, { season })`, `game.rank(client, board, userId, { around: 5 })`, live with `game.watchBoard` (signed in, 10 per connection).
- Lobbies: `listed: true`; the worker calls `ctx.lobby({ meta, open })`, clients `game.lobbies(client, { prefix })`.

## Social spaces and chat

- Chat, cursors, presence and shared boards need no worker: a plain room with `send` (`volatile` for cursors) and `setState`.
- Use a worker when position matters: in a virtual office `aoiRadius` sends each person only who is near; relay nearby chat with `aoi.within` and `ctx.send(data, { to })`.

## Security checklist

- Clients send intents; the worker decides outcomes.
- Hidden information only in `private` fields or out of AOI range, never `public`.
- Tickets only from your server (`issueRoomTicket`, key with `rooms.write`) or matchmaking, always with `userId`, never logged.
- `player.meta` and inputs are untrusted; `player.ticket` is trusted.
- Scores only from the worker (`ctx.score`) or a server key (`submitScore`). Skill only from `skillLeaderboard`.

## Plan limits

Free, Pro, Scale, Team: live game rooms `rt_worker_rooms` 2, 100, 300, 1 000; queues `rt_match_queues` 2, 20, 50, 200; players waiting `rt_queued_players` 50, 2 000, 10 000, 50 000; leaderboards `rt_leaderboards` 3, 50, 200, 1 000; users per board and season `rt_leaderboard_entries` 1 000, 100 000, 500 000, 2 000 000; score writes per second `rt_score_writes_per_second` 5, 50, 200, 500. A full queue or game rooms limit answers `4429`.
