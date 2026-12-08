# Migrate

Start with the [compatibility](compat.md) table and `npx zarpa doctor --compat`, then link the folder to a Zarpa project ([deploy](deploy.md)).

## From Appwrite

The code keeps its SDK calls. Change `APPWRITE_ENDPOINT` (or wherever the endpoint is set) to the Zarpa endpoint, the project id, and the server key (a new `zk_` key; browsers get a `zpk_` key, see [keys](keys.md)).

```sh
npx zarpa import appwrite --endpoint https://cloud.appwrite.io/v1 --project <appwriteProjectId> --dry-run
npx zarpa import appwrite --endpoint https://cloud.appwrite.io/v1 --project <appwriteProjectId> [--only schema,users,teams,data,files,code] [--yes] [--resume]
```

- The Appwrite key comes from `APPWRITE_API_KEY`, a hidden prompt or stdin, never an argument. Give it read scopes for what you import; `users.read` is needed to carry password hashes.
- Copied, in order: `schema` (databases, collections, attributes, indexes, permissions, buckets), `users` (with password hashes, labels, status, verification, preferences), `teams` (confirmed memberships), `data` (documents keeping `$id`, `$permissions` and dates), `files` (keeping ids and permissions), `code` (each function's and site's active deployment into `appwrite-code/`, to deploy with zarpa).
- Not copied: sessions (people sign in again), keys, platforms, OAuth2 and mail provider settings.
- `--dry-run` reports what would be copied. `--resume` continues a stopped import without duplicates (state in `.zarpa/import.json`: ids and counts only). The target is the folder's linked project (`--target-project` to choose).

## From Supabase

```sh
npx zarpa import supabase --dry-run
npx zarpa import supabase [--only users,tables] [--ca supabase-ca.pem] [--yes]
```

Through a database URL (from `SUPABASE_DB_URL`, a hidden prompt or stdin; used read-only): users with their bcrypt hashes, and the tables of `public` as collections with their rows. RLS policies become a checklist of permissions to set ([permissions](permissions.md)); they are not translated automatically. Edge functions, SQL functions and realtime channels are rewritten by hand.

## From Firebase

```sh
firebase auth:export users.json --format=json
npx zarpa import firebase --users users.json [--rules firestore.rules] [--yes]
```

Users with their password hashes (the hash signer key from `FIREBASE_HASH_KEY`, a hidden prompt or stdin; `--salt-separator`, `--rounds`, `--mem-cost` when the project's hash parameters differ). Firestore rules become a checklist. Firestore data, Storage and Cloud Functions are moved by hand.

## From PocketBase

```sh
npx zarpa import pocketbase --url https://pb.example.com --dry-run
npx zarpa import pocketbase --url https://pb.example.com [--only schema,users,data,files] [--sqlite copy-of-data.db] [--yes] [--resume]
```

PocketBase 0.23 or newer, running and reachable (`--url` or `POCKETBASE_URL`; plain `http://` only for localhost). Sign in as a superuser with `POCKETBASE_TOKEN`, or `POCKETBASE_ADMIN_EMAIL` plus `POCKETBASE_ADMIN_PASSWORD` (or the hidden prompt); never as arguments.

- `schema`: base collections become collections of the `main` database. Field types: text, email, url, editor → string; number → integer (`onlyInt`) or float; bool → boolean; date → datetime; select → enum (one value) or string array; json → string (JSON text: `JSON.parse` it); relation → the plain id (or ids) as strings, because Zarpa has no relationship attributes; file → Zarpa file id(s). Indexes are kept (unique stays unique; partial and expression indexes are listed). A collection with file fields gets a bucket of the same id. View collections are skipped.
- `users`: records of every auth collection become users with the same id, email, name and verification, labelled with their collection name. Passwords are kept as bcrypt hashes when PocketBase gives them: through its superuser SQL API (0.39+), or with `--sqlite` from a consistent copy of `pb_data/data.db` (`sqlite3 data.db ".backup copy.db"`, a PocketBase backup, or the file of a stopped PocketBase), opened read-only and immutable. A hash from the copy is used only when the copy's `updated` equals the server's, so a stale copy never brings back an old password. Otherwise users are created without a password and the report says they must reset it (`account.createRecovery`). A user whose id or email is already taken on Zarpa (an earlier sign-up, or the same email in another auth collection) is reported as a conflict and gets no profile. Other profile fields of the auth collection go to a collection of the same name, one document per user id.
- `data`: records become documents keeping their id and `created`/`updated` dates. Hidden fields are read through the SQL API or `--sqlite`; without either, the report names the hidden fields whose values did not arrive.
- `files`: each record file is streamed into the collection's bucket; the record's file field already holds the new file id.
- API rules are not translated: the report lists each with a suggested permission that is never broader (`""` → `any`, `@request.auth.id != ""` → `users`, `owner = @request.auth.id` → document security with `user:<id>`, `null` → server keys only). Zarpa's `read` also lists, so it comes from `listRule` and `viewRule` together (the narrower one). An owner-scoped `createRule` needs a function, never a bare `create("users")`. `authRule` and `manageRule` are listed too. Collections and buckets start with no permissions.
- Stop writes to PocketBase during the import: records created meanwhile can be missed.
- Not copied: superusers, OAuth2 and mail settings, hooks (`pb_hooks`), sessions.

## Code changes to expect

- Supabase, Firebase or PocketBase client calls become Appwrite SDK calls (`Databases`, `Account`, `Storage`, `Functions`). A PocketBase filter string becomes a `Query` array (`a = "x" && n > 1` → `[Query.equal("a", "x"), Query.greaterThan("n", 1)]`); `expand` becomes reading the related documents by id.
- Row-level security policies and PocketBase API rules become collection and document permissions.
- Server code that used a service-role key uses a `zk_` key with only the scopes it needs, on the server only.
- Realtime listeners move to Appwrite realtime channels or [rooms](rooms.md).
