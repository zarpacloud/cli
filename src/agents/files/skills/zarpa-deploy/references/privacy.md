# Compliance: LGPD, GDPR, LOPDP and CCPA

Privacy laws give your app's users the right to get a copy of their data and to have their account deleted. Zarpa gives you the tools; answering the requests stays your job.

## What Zarpa does for you

- **Self-service deletion.** `privacy.deleteAccount` of `@zarpa/sdk` (the Appwrite SDKs have no such method; from any other SDK or language send `DELETE /v1/account` with the user's session, example below) works for every project unless you turn it off. It needs a recent sign-in (15 minutes by default, 5–1 440) or the password in the body; otherwise `401 user_reauth_required`.
- **Grace period.** The account is locked and every session closed for the project's grace days (7 by default, 0–30). The user takes it back with email and password (`POST /v1/zarpa/account/restore`, `privacy.restoreAccount`); your server with `POST /v1/zarpa/users/<id>/restore` (`users.write`). Signing in meanwhile answers `403 user_deletion_pending`.
- **Cascade.** At the date, the account goes with its sessions, sign-in methods, tokens and team memberships; messages addressed only to the user lose their body and address. Opt-ins in the console (Project → Privacy): the files the user uploaded, and documents of the collections you declare (owner attribute, mode **delete** or **anonymize**; a document shared with anyone else is anonymized, never deleted). `DELETE /v1/users/<id>` (`users.write`) runs the same cascade at once.
- **Your code hears it.** Functions subscribed to `users.*.delete` get `{"$id", "event"}`: the id only.
- **Export.** `GET /v1/account/export` (the user, same recent-sign-in rule, 3 a day) and `GET /v1/zarpa/users/<id>/export` (`users.read`): profile, preferences, sessions, sign-in methods, memberships, documents of the declared collections and the list of uploaded files, 1 000 documents per page (`cursor`). Never a password hash or a secret.
- **Proof.** Each deletion leaves a record with a hash of the id, its origin (`self`, `key`, `console`, `restore`), the dates and how many rows of each kind; never an email, a name or the id itself. `GET /v1/zarpa/users/erasures` and `…/erasures/verify?userId=<id>` (`users.read`).
- **Restores do not bring people back.** Restoring a snapshot taken before a deletion deletes that user again before the project serves.

## What you must do

- Declare in the console the collections that hold users' data, with the attribute that names the owner.
- Clean everything else (other collections, your own server, caches) in a function on `users.*.delete`; the same event may arrive twice, so make it idempotent.
- Ask the third parties you sent data to (payments, analytics, email lists) to delete it.
- Publish a privacy notice that says what you keep, why and for how long, and answer requests within the legal deadline.

## How long backups and logs keep data

| Where | Kept |
| --- | --- |
| Project snapshots | the plan's days: Free 1, Pro 7, Team 14, Dedicated 30 |
| Server backup | 30 days |
| System logs | 30 days, without message bodies or addresses |

A deleted user's data lives in these copies until they expire, and comes back only through a restore, which deletes them again.

## Answering a request

1. Confirm who asks: the request comes from the account's email, or they make it in your app while signed in.
2. A copy: they download it in your app, or you run `npx @zarpa/cli privacy export <userId> -o data.json --key-env ADMIN_KEY` (a project key with `users.read` in that variable) and send the file safely.
3. A deletion: they delete their account in your app, or you call `DELETE /v1/users/<id>` with your server key.
4. Changed their mind: `npx @zarpa/cli privacy restore <userId> --yes --key-env ADMIN_KEY` (a key with `users.write`) during the grace period.
5. Keep the proof: `npx @zarpa/cli privacy erasures --verify <userId> --key-env ADMIN_KEY` answers whether and when that id was deleted.

```sh
curl -X DELETE "$ENDPOINT/account" -H "X-Appwrite-Project: $PROJECT" \
  -H "X-Appwrite-Session: $SESSION" -H 'content-type: application/json' -d '{"password":"…"}'
```

## This is not legal advice

These tools help you meet requests; using Zarpa does not by itself make an app compliant with any law. Check your obligations with a lawyer where you operate.
