# Migrate

Start with the [compatibility](compat.md) table and `npx @zarpa/cli doctor --compat`, then link the folder to a Zarpa project ([deploy](deploy.md)).

## From Appwrite

The code keeps its SDK calls. Change `APPWRITE_ENDPOINT` (or wherever the endpoint is set) to the Zarpa endpoint, the project id, and the server key (a new `zk_` key; browsers get a `zpk_` key, see [keys](keys.md)).

```sh
npx @zarpa/cli import appwrite --endpoint https://cloud.appwrite.io/v1 --project <appwriteProjectId> --dry-run
npx @zarpa/cli import appwrite --endpoint https://cloud.appwrite.io/v1 --project <appwriteProjectId> [--only schema,users,teams,data,files,code] [--yes] [--resume]
```

- The Appwrite key comes from `APPWRITE_API_KEY`, a hidden prompt or stdin, never an argument. Give it read scopes for what you import; `users.read` is needed to carry password hashes.
- Copied, in order: `schema` (databases, collections, attributes, indexes, permissions, buckets), `users` (with password hashes, labels, status, verification, preferences), `teams` (confirmed memberships), `data` (documents keeping `$id`, `$permissions` and dates), `files` (keeping ids and permissions), `code` (each function's and site's active deployment into `appwrite-code/`, to deploy with zarpa).
- Not copied: sessions (people sign in again), keys, platforms, OAuth2 and mail provider settings.
- `--dry-run` reports what would be copied. `--resume` continues a stopped import without duplicates (state in `.zarpa/import.json`: ids and counts only). The target is the folder's linked project (`--target-project` to choose).

## From Supabase

```sh
npx @zarpa/cli import supabase --dry-run
npx @zarpa/cli import supabase [--only users,tables] [--ca supabase-ca.pem] [--yes]
```

Through a database URL (from `SUPABASE_DB_URL`, a hidden prompt or stdin; used read-only): users with their bcrypt hashes, and the tables of `public` as collections with their rows. RLS policies become a checklist of permissions to set ([permissions](permissions.md)); they are not translated automatically. Edge functions, SQL functions and realtime channels are rewritten by hand.

## From Firebase

```sh
firebase auth:export users.json --format=json
npx @zarpa/cli import firebase --users users.json [--rules firestore.rules] [--yes]
```

Users with their password hashes (the hash signer key from `FIREBASE_HASH_KEY`, a hidden prompt or stdin; `--salt-separator`, `--rounds`, `--mem-cost` when the project's hash parameters differ). Firestore rules become a checklist. Firestore data, Storage and Cloud Functions are moved by hand.

## From PocketBase

```sh
npx @zarpa/cli import pocketbase --url https://pb.example.com --dry-run
npx @zarpa/cli import pocketbase --url https://pb.example.com [--only schema,users,data,files] [--sqlite copy.db] [--yes] [--resume]
```

PocketBase 0.23+, reachable (`--url` or `POCKETBASE_URL`). Superuser sign-in from `POCKETBASE_TOKEN`, or `POCKETBASE_ADMIN_EMAIL` plus `POCKETBASE_ADMIN_PASSWORD` (or the hidden prompt), never as arguments.

- `schema`: base collections become collections of `main` (select → enum or string array, json → JSON text, relation → plain id strings, file → Zarpa file ids); indexes kept; a collection with files gets a bucket of the same id. View collections are skipped.
- `users`: auth records keep id, email, name and verification. Passwords stay as bcrypt hashes through the SQL API (0.39+) or `--sqlite` (a consistent copy of `pb_data/data.db`, read-only); otherwise people reset them. A taken id or email is reported as a conflict.
- `data` keeps ids and dates; `files` go into the collection's bucket.
- API rules become a checklist of permissions, never broader. Stop writes during the import. Not copied: superusers, OAuth2 and mail settings, `pb_hooks`, sessions.

## Code changes to expect

- Supabase or Firebase or PocketBase client calls become Appwrite SDK calls (`Databases`, `Account`, `Storage`, `Functions`). A PocketBase filter becomes a `Query` array; `expand` becomes reading the related documents by id.
- Row-level security policies and PocketBase API rules become collection and document permissions.
- Server code that used a service-role key uses a `zk_` key with only the scopes it needs, on the server only.
- Realtime listeners move to Appwrite realtime channels or [rooms](rooms.md).
