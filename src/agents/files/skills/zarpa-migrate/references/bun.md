# Bun

## Runtimes

| Runtime | What it is |
| --- | --- |
| `bun-1.5` | Bun 1.5.0 (Alpine), the newest. Choose it by name: detection picks `bun-1.4`. |
| `bun-1.4` | Bun 1.4.5 (Alpine). The default for Bun. |
| `bun-1.4-browser` | Bun 1.4.5 (Debian) with headless Chromium. |
| `bun-1.3` | Bun 1.3, kept for existing functions and apps. |

Functions take them as `runtime`, apps as `"buildRuntime"` in `site`. `Bun.cron`, `Bun.Image`, `Bun.SQL` (with SQL directo), `RedisClient` (with Zarpa KV), `Bun.spawn` and `unzip` work. `node` runs Bun, so scripts that call `node` keep working. Native addons built for glibc need `bun-1.4-browser`.

## Apps

```json
"site": { "id": "api", "framework": "node", "adapter": "ssr", "buildRuntime": "bun-1.4", "startCommand": "bun src/index.ts" }
```

- On a Bun runtime the defaults are `bun install`, `bun run build`, `bun build/index.js` (SvelteKit with adapter-node) and `bun server.js` (Next.js standalone).
- Elysia, Hono and `Bun.serve` apps are `framework: "node"`; TypeScript runs as it is. Listen on `process.env.PORT`: `Bun.serve({ port: process.env.PORT, fetch })`.
- Write only to `/tmp` or the app folder; the rest is read-only and nothing persists across restarts.

## Chromium

On `bun-1.4-browser` the browser is at `ZARPA_CHROMIUM_PATH`. Playwright: `chromium.launch({ executablePath: process.env.ZARPA_CHROMIUM_PATH, args: ["--no-sandbox", "--disable-dev-shm-usage"] })`. Puppeteer finds it on its own. Installs never download another browser. Give it 1 GB of memory or more.

## Background workers

`"appKind": "worker"` runs a process that never listens: a scheduler, a queue consumer. It is ready once it stays up 2 s, restarts when it exits, and must be always-on. Its address answers 404.

## Cron jobs that run once

An app can run in two containers at once (while a new deployment starts, or under load), so a `Bun.cron` job fires in each. Run each firing once:

```ts
import { cron, claimRun } from "@zarpa/sdk/server";

cron("*/15 * * * *", "renew-subscriptions", renewDue); // Bun.cron + a claim per run
if (await claimRun("daily-report")) await sendReport(); // any scheduler
```

A claim is `(name, minute)`; the first container wins. A failed claim skips the run.
