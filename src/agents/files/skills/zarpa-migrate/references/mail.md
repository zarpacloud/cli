# Mail

Mail leaves only through the project's **own** provider: an SMTP server or a Resend account. Without a provider, verification, recovery and invitation mails are not sent. Served through the `Messaging` API (email only; SMS, push, topics and subscribers are not served).

## Provider

- Console → Mail, or `POST /v1/messaging/providers/smtp` / `.../resend` with a key holding `providers.write` (`messaging.createSmtpProvider` / `createResendProvider` from `@zarpa/sdk/server`).
- Secrets (SMTP password, Resend `apiKey`, webhook secret) are write-only: reads show only a hint.
- `POST /v1/zarpa/messaging/providers/<id>/test` dials and authenticates without sending (6 per minute).
- With Resend, set the webhook secret (`whsec_…`) and point Resend's webhook at `<endpoint>/zarpa/messaging/webhooks/resend/<projectId>/<providerId>`, so bounces and complaints are recorded.

## Sending

```ts
import { ID, Messaging } from '@zarpa/sdk/server';
await new Messaging(serverClient).createEmail({
  messageId: ID.unique(), subject: 'Welcome', content: '<p>Hi</p>', html: true, users: [userId],
});
```

Needs `messages.write` (keys and functions; never users). Recipients come from `users` (their email) and `emails`, at most 100; `topics`, `targets`, `cc`, `bcc`, attachments and drafts are not served. Recipients per hour are capped by the plan (`429` with `Retry-After`). Addresses that bounced or complained are suppressed (`GET /v1/zarpa/messaging/suppressions`); remove one only when the person asks. A project with high bounce or complaint rates is paused automatically; only Zarpa support lifts the pause (`GET /v1/zarpa/messaging/status`).

## System mails

Account verification, password recovery and team invitations use built-in templates in `es`, `en`, `pt`, `zh`, `ja` (others fall back to `en`). Override one with `PUT /v1/zarpa/messaging/templates/<type>/<locale>` (`invitation`, `recovery`, `verification`): a body must contain `{{redirect}}`; placeholders `{{project}}`, `{{team}}`, `{{user}}`, `{{redirect}}`, `{{expire}}` are HTML-escaped; scripts, frames and forms are refused.

The `url` given to `createVerification`, `createRecovery` or a team invitation must be on a platform of the project.

## Agents

Changing a provider's secret, which provider is enabled or where it sends, deleting a provider, and writing or removing a system template with an agent token wait for a person's approval ([approvals](approvals.md)).
