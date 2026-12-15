# Sites

A site is either **static** (the build output is served as files) or an **app with a server** (`adapter: "ssr"`: a process that listens on `$PORT`). Sites are served on their own domain, apart from the API: a default host (`npx @zarpa/cli site open`), an optional chosen label ([subdomains](subdomains.md)) and a preview host per deployment (pinned, `noindex`; [deploy](deploy.md#previews-and-rollback)).

## Static

```json
"site": { "id": "web", "name": "Web", "framework": "vite" }
```

Frameworks with static presets: `vite`, `react`, `vue`, `astro`, `sveltekit` (adapter-static), `angular`, `nuxt` (generate), `nextjs` (`output: 'export'`), `analog`, `remix`, `tanstack-start`, `react-native` (Expo web), `other`. Omitted `installCommand`, `buildCommand`, `outputDirectory` take the framework's defaults; `""` means none. Single-page apps set `"fallbackFile": "index.html"`. A finished build can be uploaded with `npx @zarpa/cli deploy --site --prebuilt dist` (static only).

## Apps with a server

| Framework | Needs | `startCommand` | Output (server bundle) |
| --- | --- | --- | --- |
| `nextjs` | `output: 'standalone'` in `next.config` | `node server.js` | `./.next/standalone` |
| `sveltekit` | `@sveltejs/adapter-node` | `node build/index.js` | `./` |
| `node` | any server on `process.env.PORT` | required | `./` |

Nuxt (Nitro), React Router / Remix with SSR, Astro with `@astrojs/node` (`mode: 'standalone'`), TanStack Start, Angular SSR, Express, Fastify, Hono, Koa and NestJS run as `framework: "node"` with their start command, for example `node .output/server/index.mjs` for Nuxt and TanStack Start. `npx @zarpa/cli link` detects these and proposes the config edits.

- `staticDirectories` (`node` only, up to 8): folders of the bundle served as files at the root without the app (`dist/client`, `.output/public`, `public`). New apps default to `["public"]`; `[]` sends everything to the app. Files there skip the app's middleware and are public.
- Next.js serves `.next/static` and `public`; SvelteKit serves `build/client`.
- The app must listen on `process.env.PORT` within 18 s. It gets every site variable (secret ones too), plus `APPWRITE_SITE_API_ENDPOINT` (the API for the server) and `ZARPA_SITE_PUBLIC_ENDPOINT` (for browser code).
- Needs a plan with functions (it runs like one): bodies up to 10 MiB, no WebSockets, the plan's timeout per request.
- Requests wait up to 10 s for a free slot, then `429` with `Retry-After: 1`.
- An app's own host-only cookies pass; it never receives Zarpa's cookies or keys.
- Bun apps, `worker` processes, run-once cron: [Bun](bun.md).

## Builds

- Builds run on Zarpa with the site's **non-secret** variables only (up to 32 KiB; never secret ones) plus `ZARPA_SITE_PUBLIC_ENDPOINT`. Public values the browser needs (`NEXT_PUBLIC_*`, `VITE_*`) must be non-secret variables.
- Build memory: 4096 MB by default, shared by the processes and the in-memory `/code` folder. Cap a bundler's heap in the build command: `"buildCommand": "NODE_OPTIONS=--max-old-space-size=1536 npm run build"` , or set the public site variable `NODE_OPTIONS` to only `--max-old-space-size=<MB>` (256 to 4096; nothing else).
- `/tmp` is small and `noexec`, so native addons loaded from it fail: for `@swc/core` add the non-secret variable `SWC_NATIVE_BINDING_CACHE=/code/.swc-cache`.
- An upload or build output with a live `zk_` key or `zat_` token is refused. A failed deployment carries `errorClass` and `fix` ([errors](errors.md)).

## Light sites

Use hashed file names (cached a year), images under 500 KB, no videos or source maps. `npx @zarpa/cli deploy --site` prints the weight ([traffic](traffic.md)).

## Custom domains

`npx @zarpa/cli domains add <domain> [--site <id>]` (MCP `site` op `domain.add`; `deploy` scope, no approval) prints: a subdomain one CNAME to `<token>.edge.zarpa.run` (or TXT + CNAME), a root TXT + A/AAAA or ALIAS, a wildcard two CNAMEs ([SaaS](saas-domains.md)). `npx @zarpa/cli domains verify <domain>` checks now (exit 1 until verified); HTTPS follows. Later only the pointing is re-checked (6 h; hourly when failing): the first failure warns the owners, 3 drop it; fixed DNS restores it within 7 days (later: TXT again). Not a web platform: API calls from its pages need one. Removing a verified one with an agent token waits for approval. `custom_domains` per project: Free 0, Pro 10, Team 50.

## Limits

Files: at most 20 000, no symlinks. Server bundle: 256 MiB. Uploads: 30 000 000 bytes. Size (`site_max_bytes`) and deployments kept are per plan; older non-active ones are pruned.
