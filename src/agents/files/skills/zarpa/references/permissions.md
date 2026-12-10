# Permissions

Zarpa permissions are roles on collections, documents, buckets and files, plus column rules and sub-teams. API keys bypass all of it, so the rules matter for browser and user requests.

## Layers

| Layer | Decides | Where |
| --- | --- | --- |
| Collection permissions | which actions a role has on every document | the collection's `permissions` |
| Document permissions | which documents a role reaches (only with `documentSecurity: true`) | each document's `$permissions` |
| Column rules | which attributes of a reachable document a role reads or writes | `PUT /v1/zarpa/databases/{db}/collections/{col}/attributes/{key}/access` |
| Bucket and file permissions | the same for files (`fileSecurity`) | bucket `permissions`, file `$permissions` |

Actions: `read`, `create`, `update`, `delete`, and `write` (= create + update + delete). A permission string is `action("role")`, for example `read("users")`.

## Roles

`any` (everyone), `guests` (not signed in), `users` (signed in), `users/verified`, `user:<id>`, `user:<id>/verified`, `team:<id>` (every member), `team:<id>/<role>` (members with that team role), `member:<membershipId>`, `label:<name>`.

- Labels are set only with a server key (console, seed, a server route), never by the user, so `label:admin` is safe for admin checks.
- Build strings with `Permission.read(Role.team(id))` (`@zarpa/sdk`) or `perm` from `@zarpa/sdk` (see [sdk](sdk.md)); never concatenate user input.

## Safe defaults

- Private per-user data: `documentSecurity: true`, collection `create("users")`, each document `read("user:<id>")`, `update("user:<id>")`, `delete("user:<id>")`.
- Public content: a separate public collection (or column rules, below) with `read("any")`, written only from your server with a key. `read("any")` exposes every attribute to a plain REST call.
- Never give `any` or `guests` a write. Public forms post to your server route, which writes with the key after its own checks.

## Organizations (multi-tenant)

1. The organization is a team: `teams.create` (`teamId: "acme"`); its creator is `owner`.
2. Groups are team roles (`team:acme/sales`) or child teams: `POST /v1/teams` with `parentId: "acme"` (owner of the parent or a server key; at most three levels).
3. Tenant documents carry the team's permissions, for example `read("team:acme")` and `update("team:acme/admin")`, with `documentSecurity` on. Never `read("users")` on such a collection: every signed-in user would read every tenant (the doctor reports `collection_tenant_without_team_permission`).

Sub-team rules: members of a child team also hold the plain parent role `team:acme`, never a parent sub-role or `owner`. Consequences: the parent's owner does not see or control sub-team members; a sub-team owner can admit people who then read what is shared with `team:acme`; removing someone from the parent does not remove their access through a child team. Share organization-wide documents with a role such as `team:acme/staff` when sub-team members should not read them, keep the organization owner as owner of every sub-team, and offboard from every descendant team.

## Column rules

A rule per attribute: `{"read": [...], "write": [...]}`. `null` = inherit (collection and document permissions only), `[]` = server keys only. Entries are roles or `$update` / `$delete` (whoever may update / delete that document).

```http
PUT /v1/zarpa/databases/shop/collections/customers/attributes/phone/access
X-Zarpa-Project: <project id>
X-Zarpa-Key: <server key with attributes.write>

{"read": ["team:acme/support", "$update"], "write": ["team:acme/support"]}
```

`X-Appwrite-Project` and `X-Appwrite-Key` also work.

- A reader without access gets the document without that attribute (absent, never `null`); filtering, sorting or searching on it fails like an unknown attribute; writing it answers `401 user_unauthorized`.
- Keys bypass rules; function event payloads carry the full document.
- One collection with `read("any")` plus rules on private attributes replaces a separate public copy.
- A rule change reaches every server within 5 seconds.
- Writes reveal attribute names (never values); a unique index on a hidden but writable attribute reveals whether a value exists elsewhere.

`@zarpa/sdk/server` has `access(client).set(...)` for rules.
