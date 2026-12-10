# Restore

Zarpa keeps snapshots of each project's database and can put one back, per project, without touching other projects.

## Snapshots

- **Nightly**: every night, for projects that changed.
- **Before a change**: when a person approves a destructive operation (a collection, attribute, database or bucket delete, a schema prune, a restore), or deletes a bucket from the console, the project is dumped first and the snapshot is linked to that change. This is the one to use after a bad delete.
- How long snapshots are kept depends on the plan ([limits and plans](limits-and-plans.md), the pricing page); `npx @zarpa/cli db snapshots` shows each one's expiry.
- Restoring to an arbitrary moment is not available: the engine refuses it (`403 general_service_disabled`) and says to restore a snapshot instead.

```sh
npx @zarpa/cli db snapshots [--json]
```

## Restoring

```sh
npx @zarpa/cli db restore --snapshot <id>          # a snapshot
npx @zarpa/cli db restore status [<restoreId>]     # state, pause, report
npx @zarpa/cli db restore undo <restoreId>         # swap back, within 7 days
npx @zarpa/cli db restore cancel <restoreId>       # a restore still queued; refused once it started
```

The person confirms by typing the project id (`--yes` only for scripts). An owner or admin restores at once. With an agent token, a restore, an undo and a cancel each become an [approval](approvals.md): the CLI prints the approval id and waits for the decision, then for the restore. Developers and viewers cannot restore. Agents: never pass `--yes` for a person; explain what will be lost (everything written after the snapshot) and let them decide.

## How it works

A restore never runs in place: a new database is built from the snapshot, brought to the current schema version, then swapped in. The project answers `503` with `Retry-After` for the few seconds of the swap. Only one restore runs at a time (`409 restore_in_progress`). The previous database is kept 7 days for **undo** (it counts toward the organization's database storage meanwhile). The report gives per-collection counts before and after, users, missing files and the pause.

## What is not restored

- Usage and billing counters, sign-in failure counters, mail unsubscribes and suppressions: the live values win.
- Sessions and tokens revoked since then stay revoked; a newer password or a block of a user is kept (a restore never brings back a compromised password).
- Pending mails, queued function events and open transactions are emptied; realtime clients resync.
- Keys, platforms, functions, sites and mail providers (use deployments and rollback for code).
- File objects: rows whose file is gone answer `404`. Files of a bucket deleted by a person, directly or through an approval, are kept only when a snapshot was taken just before that delete, and only for the shorter of the plan's snapshot retention and 7 days; restoring that snapshot within that time brings them back. With no snapshot (no snapshot storage on the server, a plan that keeps none, or a database too large to snapshot) they cannot be recovered; a delete made with a server key erases them at once.

## After a bad delete

1. Stop writes that would make it worse.
2. `npx @zarpa/cli db snapshots`: find the `pre_change` snapshot of that delete's approval (or the last nightly one before it).
3. `npx @zarpa/cli db restore --snapshot <id>` (the person confirms; an agent gets an approval and reports its id).
4. Check `npx @zarpa/cli db restore status`; if it went wrong, `npx @zarpa/cli db restore undo <id>` within 7 days.
