# Mail

Mail leaves only through the project's **own** provider: an SMTP server or a Resend account. Without a provider, verification, recovery and invitation mails are not sent. Served through the Appwrite `Messaging` API (email here; [SMS and WhatsApp](text-messages.md) use the same queue; push, topics and subscribers are not served).

## Provider

- Console → Mail, or `POST /v1/messaging/providers/smtp` / `.../resend` with a key holding `providers.write` (`messaging.createSmtpProvider` / `createResendProvider` in `node-appwrite`).
- Secrets (SMTP password, Resend `apiKey`, webhook secret) are write-only: reads show only a hint.
- `POST /v1/zarpa/messaging/providers/<id>/test` dials and authenticates without sending (6 per minute).
- With Resend, set the webhook secret (`whsec_…`) and point Resend's webhook at `<endpoint>/zarpa/messaging/webhooks/resend/<projectId>/<providerId>`, so bounces and complaints are recorded.

## Sending

```ts
import { ID, Messaging } from 'node-appwrite';
await new Messaging(serverClient).createEmail({
  messageId: ID.unique(), subject: 'Welcome', content: '<p>Hi</p>', html: true, users: [userId],
});
```

Needs `messages.write` (keys and functions; never users). Recipients come from `users` (their email) and `emails`, at most 100; `topics`, `targets`, `cc`, `bcc`, attachments and drafts are not served. Recipients per hour are capped by the plan (`429` with `Retry-After`). Addresses that bounced or complained are suppressed (`GET /v1/zarpa/messaging/suppressions`); remove one only when the person asks. A project with high bounce or complaint rates is paused automatically; only Zarpa support lifts the pause (`GET /v1/zarpa/messaging/status`).

## Resend and retry

A message keeps its body for the project's resend window (7 days by default, 0–30; 0 removes it at delivery), set with `PUT /v1/zarpa/messaging/settings {"bodyDays"}` (`providers.write`). Within it:

- `POST /v1/zarpa/messaging/messages/<id>/resend {"only": "failed" | "all"}` sends it again as a **new** message (`resendOf` points to the original, which lists it in `resends`). `failed` is the default for a failed message. It counts toward the cap and respects the pause and suppressions; suppressed recipients come back in `skipped`. Past the window: `409 message_body_gone`.
- `POST /v1/zarpa/messaging/messages/retry {"ids": [...]}` (at most 100) or `{"filter": {"channel", "since", "until"}}` (the 100 oldest failed; `more` says whether others are left) answers one `{messageId, result, newMessageId, reason}` per message. A message has at most one retry on its way, so a double click never sends twice.
- `GET /v1/zarpa/messaging/suppressions/<address>` says why an address is suppressed, since when and which message caused it.
- Verification, recovery and team invitation mails are never copied: `POST /v1/zarpa/users/<id>/mail/verification` or `…/mail/recovery` (`users.write`) and `POST /v1/zarpa/teams/<teamId>/memberships/<membershipId>/resend` (`teams.write`) issue a fresh one.

All need `messages.write` unless stated. In the SDK: `messaging(client).resend`, `.retryFailed`, `.explainSuppression` from `@zarpa/sdk/server`; in a terminal: `npx @zarpa/cli messages resend <id>`, `npx @zarpa/cli messages retry --ids a,b --yes`, `npx @zarpa/cli messages why <address>`. Message bodies never show in the CLI.

## System mails

Account verification, password recovery and team invitations use built-in templates in `es`, `en`, `pt`, `zh`, `ja` (others fall back to `en`). Override one with `PUT /v1/zarpa/messaging/templates/<type>/<locale>` (`invitation`, `recovery`, `verification`): a body must contain `{{redirect}}`; placeholders `{{project}}`, `{{team}}`, `{{user}}`, `{{redirect}}`, `{{expire}}` are HTML-escaped; scripts, frames and forms are refused.

The `url` given to `createVerification`, `createRecovery` or a team invitation must be on a platform of the project.

## Agents

Changing a provider's secret, which provider is enabled or where it sends, deleting a provider, and writing or removing a system template with an agent token wait for a person's approval ([approvals](approvals.md)).
