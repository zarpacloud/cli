# Approvals

Destructive or sensitive operations requested with an agent token (CLI, MCP, or a session key the agent minted) are stored, not run. The answer is `202`:

```json
{"message": "...", "code": 202, "type": "approval_required", "version": "...", "approvalId": "..."}
```

An owner or admin of the organization (a person, never a token) approves or rejects it in the console (Approvals). Approved requests run then, through the same checks, with the agent's scopes. People's own keys and project API keys are never gated: they behave like Appwrite's.

## What waits

| Action | Trigger |
| --- | --- |
| `project.delete` | deleting a project |
| `database.delete`, `collection.delete`, `attribute.delete`, `bucket.delete` | schema deletes (also each removal of `zarpa schema prune`) |
| `function.delete`, `site.delete` | deleting a function or a site |
| `domain.delete` | removing a verified custom domain (adding or verifying one never waits) |
| `site.always_on` | turning an app always-on or making it larger (a paid add-on); turning it off or smaller never waits |
| `platform.add` | a new web domain or app platform (not the project's own site hosts or `localhost`: those need no platform or are added at once) |
| `user.update` | changing a user's password, email, phone or status |
| `user.token` | creating a login token for a user (the person sees the secret, the agent never) |
| `function.create`, `function.update`, `function.activate`, `function.variable.*`, `function.execute` | only for a function that holds or asks for a sensitive scope: `users.read`, `users.write`, `teams.write`, `providers.write`, `functions.write`, `executions.write` |
| `provider.update`, `provider.delete`, `template.update`, `template.delete` | mail provider secrets, which provider sends, system mail templates |
| `oauth2.update` | OAuth2 login provider settings |
| `site.vcs.link`, `function.vcs.link` | linking a site or function to a GitHub repository, or changing the link (unlinking never waits) |
| restore, restore undo, restore cancel | restoring the project database, swapping it back, cancelling a queued restore ([restore](restore.md)) |

Agent tokens can never decide approvals, manage members, invitations or agent tokens, list or delete API keys, or suspend projects.

## How an agent continues

1. Tell the person what is waiting, with the `approvalId`, and that an owner or admin approves it in the console.
2. Continue with independent work; do not retry the same request (it would store a second approval).
3. Check the result later: the MCP `approvals` tool, or the console. A pending approval ends `failed` if the project is deleted, the token revoked, or the requesting member loses the role or project.
4. An agent's upload to a function with sensitive scopes is built but not activated until a person approves the activation.

`npx @zarpa/cli deploy` prints each waiting approval (a new web platform, a sensitive function scope) and goes on with the rest.
The error's `fix` has `kind: "wait_approval"` and the `approvalId` ([errors](errors.md#approval_required)).
