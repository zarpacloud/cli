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

## Code changes to expect

- Supabase or Firebase client calls become Appwrite SDK calls (`Databases`, `Account`, `Storage`, `Functions`).
- Row-level security policies become collection and document permissions.
- Server code that used a service-role key uses a `zk_` key with only the scopes it needs, on the server only.
- Realtime listeners move to Appwrite realtime channels or [rooms](rooms.md).
