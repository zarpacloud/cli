# SMS and WhatsApp

Text messages leave through the project's **own** provider account: you pay the provider, Zarpa never resells messages. SMS and WhatsApp come with paid plans.

## Which provider

| Provider | Channel | Pick it when |
| --- | --- | --- |
| Twilio | SMS | you want the widest country coverage, or already use Twilio (Appwrite's `createTwilioProvider` works as is) |
| Vonage | SMS | you already use Vonage (Appwrite's `createVonageProvider` works as is) |
| Telnyx | SMS | you already use Telnyx; created in the console or with `POST /v1/zarpa/messaging/providers/telnyx` |
| WhatsApp Cloud API | WhatsApp | your own Meta business number; created in the console or with `POST /v1/zarpa/messaging/providers/whatsapp` |

Secrets (auth tokens, API secrets, access tokens) are write-only: reads show only a hint. An agent token that sets a secret or turns a provider on waits for a person's approval. `POST /v1/zarpa/messaging/providers/<id>/test-send {"to": "+593…"}` sends one real message and says what the provider answered (6 per minute, counts toward the daily cap); from a terminal: `npx @zarpa/cli messages test <providerId> --to +593991234567`.

## Webhook

Each provider shows its `webhookUrl`: paste it in the provider's dashboard. It brings delivery states (`delivered`, `undelivered`, `read`), opt-outs and, for WhatsApp, the messages users send you. Every call is checked with the provider's own signature; one that fails is ignored.

## Sending

Numbers are E.164 (`+` and the country code); recipients are `users` (their phone on the account) or `phones`. Needs `messages.write` (keys and functions; never users).

```ts
import { createServerClient, messaging, readServerConfig } from '@zarpa/sdk/server';
const m = messaging(createServerClient(readServerConfig(process.env)));
await m.sendSms({ content: 'Tu código es 123456', phones: ['+593991234567'] });
await m.sendWhatsapp({ users: [userId], template: { name: 'pedido_listo', language: 'es', params: ['Ana'] } });
```

```sh
curl -X POST "$ENDPOINT/messaging/messages/sms" -H "X-Appwrite-Project: $PROJECT" -H "X-Appwrite-Key: $KEY" \
  -H 'content-type: application/json' -d '{"messageId":"unique()","content":"Hola","phones":["+593991234567"]}'
```

SMS are the Appwrite `createSms` route (`topics`, `targets` and drafts are not served). Long texts go as several segments; the message shows `segments`. Text messages share the mail queue: list, get, delete, [resend and retry](mail.md#resend-and-retry) work the same.

## WhatsApp templates and the 24-hour window

Meta allows free text only to a number that wrote to you in the last 24 hours; anything else must be an approved template (they live in your Meta account; `GET /v1/zarpa/messaging/whatsapp/templates` lists them). Free text outside the window answers `409` with the fix `whatsapp_window_closed`. Without the webhook secret set, only templates are sent.

## Caps that protect your provider balance

- **Plan**: recipients per day per channel. Free 0, Pro 1 000, Team 10 000; dedicated plans have no cap. Without the channel: `403 general_service_disabled` with the fix `text_not_in_plan`.
- **Project**: your own daily cap per channel, 200 SMS and 500 WhatsApp by default, up to the plan's (`PUT /v1/zarpa/messaging/settings`, `providers.write`). Past it: `429` with `Retry-After` until 00:00 UTC and the fix `text_daily_cap_reached`. Two sends at once never pass it.
- **Pause**: many permanent failures or opt-outs pause the channel; it is lifted in the console.

## Opt-outs

`STOP` (and the usual equivalents) arriving through the webhook suppresses the number; `START` lifts it. Numbers the provider already blocks are suppressed too. A suppressed number is skipped and listed; `npx @zarpa/cli messages why +593991234567` explains it.
