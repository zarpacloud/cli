# Database

The Appwrite `Databases` API (and its `TablesDB` spelling: tables, columns, rows) on Postgres. Each project has its own database; every request runs under the caller's permissions ([permissions](permissions.md)).

## Schema

Declare it in [zarpa.json](zarpa-json.md) and run `npx @zarpa/cli deploy --schema`. Schema routes need a key (users and guests never change schema).

- Attribute types: `string` (`size`), `integer`, `float` (`min`/`max`), `boolean`, `datetime`, `email`, `url`, `ip`, `enum` (`elements`), each optionally `array`. Not served: relationship and spatial attributes, attribute updates (`PATCH`).
- Index types: `key`, `unique`, `fulltext`. Index the attributes you filter and sort on.
- System attributes: `$id`, `$createdAt`, `$updatedAt`, `$permissions`, `$collectionId` (also `$tableId`).

## Documents

```ts
import { Databases, ID, Permission, Query, Role } from 'appwrite';
const db = new Databases(client);
const doc = await db.createDocument({
  databaseId: 'main', collectionId: 'notes', documentId: ID.unique(),
  data: { title: 'Hi' },
  permissions: [Permission.read(Role.user(userId)), Permission.update(Role.user(userId))],
});
const { documents, total } = await db.listDocuments({
  databaseId: 'main', collectionId: 'notes',
  queries: [Query.equal('status', 'published'), Query.orderDesc('$createdAt'), Query.limit(25)],
});
```

Served: get, list, create, update, upsert, delete, increment and decrement. Not served: bulk writes (several documents in one request). Without `permissions` on create, the signed-in creator gets read, update and delete on its document; with a key, none are added.

## Queries

`Query.equal`, `notEqual`, `lessThan(Equal)`, `greaterThan(Equal)`, `between`, `notBetween`, `isNull`, `isNotNull`, `startsWith`, `endsWith`, `contains`, `search` (needs a `fulltext` index), `select`, `orderAsc`/`orderDesc`, `limit`, `offset`, `cursorAfter`/`cursorBefore`, `and`/`or`.

- Page with `cursorAfter` for long lists; the plan caps `limit`. A short page is not the end: stop on an empty page.

## Transactions

`createTransaction`, then writes with `transactionId`, then `updateTransaction({ commit: true })` (or `rollback: true`). The commit applies every staged write in one database transaction: one failure rolls them all back. Permissions are checked when staged and again at commit. Reads inside a transaction are not served.

## Counters

Use `incrementDocumentAttribute` / `decrementDocumentAttribute` (atomic) instead of read-modify-write. A counter on an attribute hidden by a column rule needs read access too.

## Schema changes

`deploy --schema` only adds: new collections, attributes, indexes, buckets. It never deletes or changes a type, size or `required`. To change a type: add a new attribute, backfill it with a script or function, switch the code, then remove the old one.
`npx @zarpa/cli schema diff` lists what `zarpa.json` adds, changes and lacks (exit 1 when they differ); `npx @zarpa/cli schema prune` removes what it lacks, with its data (with an agent token each removal waits for approval). See [deploy](deploy.md#schema-changes).

## Realtime

Document writes are published on realtime channels (`databases.<db>.collections.<c>.documents`), filtered by read permissions. See [realtime](realtime.md).
