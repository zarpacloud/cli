# Files

The Appwrite `Storage` API: buckets, chunked uploads, downloads, views, image previews and file tokens.

## Buckets

Declare them in [zarpa.json](zarpa-json.md) (`buckets[]`) and run `npx @zarpa/cli deploy --schema`.

- `fileSecurity: true` lets each file carry its own `$permissions`; otherwise only bucket permissions apply.
- `maximumFileSize` in bytes (at most 5 GB) and `allowedFileExtensions` are enforced on upload.
- `public: true` only when anyone may download on purpose. Anonymous upload is never allowed: upload from a signed-in user or from your server.
- Files count toward the plan's file storage, together with function and site deployments.

## Upload and read

```ts
import { ID, Permission, Role, Storage } from 'appwrite';
const storage = new Storage(client);
const file = await storage.createFile({
  bucketId: 'avatars', fileId: ID.unique(), file: input.files[0],
  permissions: [Permission.read(Role.user(userId))],
});
const url = storage.getFileView({ bucketId: 'avatars', fileId: file.$id });
```

Large files go up in chunks automatically (the SDK does it). Reads: `getFile`, `getFileView`, `getFileDownload`, `getFilePreview` (resize, crop, quality, format for images).

From a server route, check the upload yourself before storing it: size cap while reading, file type by magic bytes, never trust the extension or `Content-Type`.

## Sharing one private file

Two bearer links; whoever holds one reads that file.

| | File token | Signed URL |
| --- | --- | --- |
| Create | `node-appwrite` `Tokens.createFileToken` (key with `tokens.write`) | `files.signedUrl` in `@zarpa/sdk/server` (key with `tokens.write`) |
| Stored | yes: list, change expiry, delete | no |
| Expiry | optional, any future date | 60 s to 7 days |
| Revoke | delete the token | `files.revokeSignedUrls` kills every signed link of the file |

`files.tokenUrl(config, { bucketId, fileId, token, mode })` builds the link for an `<img>` or a download. File reads never need the publishable key. The doctor reports file tokens without an expiry (`file_token_no_expiry`).

## Deleting

Deleting a bucket with an agent token waits for a person's approval ([approvals](approvals.md)). When a bucket is deleted, by a person directly or through an approval, and a snapshot was taken just before the delete, its files are kept for the shorter of the plan's snapshot retention and 7 days; restoring that snapshot within that time brings them back. Without such a snapshot (no snapshot storage on the server, a plan that keeps none, or a database too large to snapshot) deleted files cannot be recovered, and a delete made with a server key erases them at once.

## Events

A function can run on `buckets.<bucketId>.files.*.create` (also `update`, `delete`): see [functions](functions.md). Realtime channels for files accept subscriptions but deliver no events yet.
