# Auth

Users sign in with the Appwrite `Account` API. Served: email and password, anonymous sessions, JWTs, email verification, password recovery, preferences, OAuth2 (Google, GitHub, Microsoft). Not served (`501 general_not_implemented`): magic URL, email or phone OTP, MFA, passkeys, phone sign-in. Account deletion and data export are served with a grace period: see [privacy](privacy.md).

## Browser sign-in

```ts
import { Account, Client, ID } from 'appwrite';
const client = new Client().setEndpoint(endpoint).setProject(projectId);
const account = new Account(client);
await account.create({ userId: ID.unique(), email, password, name });
await account.createEmailPasswordSession({ email, password });
const me = await account.get();
```

The session lives in a cookie of the API host (`a_session_<projectId>`), or in the SDK's fallback storage when third-party cookies are blocked. Add `X-Zarpa-Client-Key` when the project requires a publishable key ([keys](keys.md)).

## Calling your own server as the user

The browser sends a short-lived JWT; the server checks it and acts.

```ts
// browser
const { jwt } = await account.createJWT();
await fetch('/api/notes', { headers: { Authorization: `Bearer ${jwt}` } });

// server (Node)
import { userFromJwt } from '@zarpa/sdk/server';
const user = await userFromJwt(publicConfig, bearer); // null when invalid or expired
```

Without `@zarpa/sdk`: a `node-appwrite` client with `.setJWT(jwt)` (no key) and `account.get()`. Never trust a user id sent in a body; derive it from the JWT. Admin checks: `user.labels.includes('admin')` (labels are set only with a server key).

For server-side rendering as the user, use the session secret (`a_session_<project>` cookie value) with a keyless client: `createSessionClient(publicConfig, { session })` in `@zarpa/sdk/server`, or `node-appwrite` `setSession`.

## OAuth2 (Google, GitHub, Microsoft)

Use the token flow (no third-party cookie): `account.createOAuth2Token`, then `account.createSession({ userId, secret })` on the return page. Keep your own random `state` and compare it before exchanging the secret, or use `auth.oauthUrl` / `auth.completeOAuth` from `@zarpa/sdk`, which do that. The `success`/`failure` URLs must be on a platform of the project (the project's own site hosts and `localhost` count automatically).

Provider setup (client id and secret) is done in the console or `PATCH /v1/project/oauth2/<provider>`; register `<endpoint>/account/sessions/oauth2/callback/<provider>/<projectId>` as the redirect URL in the provider's app. An agent's change to these settings waits for approval.

A provider sign-in whose verified email matches an existing user signs in to that user.

## Verification and recovery

`account.createVerification({ url })`, `account.createRecovery({ email, url })` and team invitations send mail through the project's own mail provider ([mail](mail.md)). The `url` must be on a platform of the project. Without a provider nothing is sent.

## Server-side user management

`node-appwrite` `Users` with a key: `users.read` (every user's data, including password hashes), `users.write` (create, block, change password, labels). An app that only re-checks accounts needs just `users.status.read`. Changing a user's password, email, phone or status with an agent token waits for approval.
