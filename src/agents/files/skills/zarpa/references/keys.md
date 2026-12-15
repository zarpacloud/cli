# Keys and tokens

| Prefix | What | Where it may live |
| --- | --- | --- |
| `zk_` | secret project key (API key) with scopes; acts as the server, bypasses permissions | server code, functions, CI. Never a browser or app bundle |
| `zpk_` | publishable key: identifies and rate-limits an app, never authenticates | browser, mobile, SSR (public by design) |
| `zat_` | agent token: an organization member's delegated access for CLIs and agents | the CLI's credential store or `ZARPA_TOKEN` |
| `zfx_` | a function execution's own key (scopes of the function) | inside the running function only |

## Secret keys (zk_)

- Sent as `X-Appwrite-Key` (`node-appwrite`: `client.setKey`). Scopes such as `documents.read`, `files.write`, `users.read`.
- Context (console → Keys): `server` (default: refused from browsers), `browser` (servers plus browsers on exact allowed origins) or `any` (Appwrite behaviour). A browser request with a `server` key answers `403 general_key_browser_forbidden`.
- Rotate with a grace period (0–168 hours, default 24) during which the old key works.
- A site deployment whose public files contain a live `zk_` key or `zat_` token is refused (`deployment_blocked_secret`); the CLI scans uploads before sending them.
- Keep the key (`SERVER_API_KEY`) out of `NEXT_PUBLIC_*`, `VITE_*` and `PUBLIC_*` variables.

## Managed app keys

A [variable](variables-and-secrets.md#generated-secrets) with `"generate": "apikey"` and `scopes` holds a project key no one sees: context `server`, no expiry, shown as "gestionada por Zarpa" in the console's Keys (revocable there).

- The fewest scopes, one by one, never more than the caller holds. An agent's request always waits for a person's approval; a key that expires cannot mint one.
- Regenerating rotates it (the old key works 24 h or until the next successful deployment); deleting the variable, site or function revokes it.

## Publishable keys (zpk_)

- Sent as `X-Zarpa-Client-Key`, or `?key=` on WebSocket handshakes and OAuth2 starts. A request with it is still a guest or the signed-in user.
- Optional `platformIds`: then an `Origin` outside those platforms is `403 general_unknown_origin`.
- `requireClientKey` on the project (console, or `clientKey.required` in `zarpa.json`): guest and user requests without a valid key answer `401 general_client_key_required`. Exempt: secret-key requests, file view/download/preview, OAuth2 callbacks, function HTTP triggers.
- With `requireClientKey` on, SSR pages that read as a visitor or user must send the key too (`createSessionClient`, `createGuestClient` or `applyClientKey` in `@zarpa/sdk`). The Appwrite web SDK's `client.subscribe` cannot send it, so its realtime handshake is refused; rooms are not affected.
- A `zpk_` sent as `X-Appwrite-Key` answers `401 general_client_key_invalid` naming the right header.

## Agent tokens (zat_)

- Scopes: `read`, `write`, `doctor`, `deploy` (code: functions and sites). Never `destructive`. Lifetime 1–90 days. Optional project list.
- A token acts with at most its member's current role, in its organization only.
- With `write` it can mint runtime keys for an app: scopes only from `documents.*`, `rows.*`, `files.*`, `teams.*`, `users.status.read`; 1–365 days (default 90); at most 20 live per token. They are deleted when the token is revoked or its member leaves or loses the project.
- It mints 15-minute session keys for API calls (what the CLI and MCP use). Deletes and other sensitive operations made through them become [approvals](approvals.md).
- `npx @zarpa/cli login --scopes read,deploy --project <id> --days 7` asks for less; the person can lower it further when approving. `npx @zarpa/cli whoami` shows what the CLI holds; `npx @zarpa/cli logout` revokes it and the keys it minted.

## users.status.read

For app servers that re-check a signed-in user (blocked, deleted, password changed, labels). `GET /v1/users` and `GET /v1/users/{id}` answer the normal User shape with only `$id`, dates, `name`, `registration`, `status`, `labels`, `passwordUpdate`, `emailVerification`, `phoneVerification` and `mfa` filled; email, phone and password hash stay empty. Lists filter only on `$id`, `status`, `labels`, `$createdAt`, `$updatedAt`. Prefer it over `users.read`, which returns every user's contact data and password hash; the doctor flags `users_read_on_app_server`.

## Which key where

- Browser: `appwrite` SDK + user session + `zpk_`, never a `zk_`.
- Server code: `node-appwrite` + `zk_` from a secret site variable, or the user's session/JWT for user-scoped reads.
- Function: its own `zfx_` (`x-appwrite-key` header), with only the `scopes` it needs.
