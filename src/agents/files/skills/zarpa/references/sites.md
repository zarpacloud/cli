# Sites

A site is either **static** (the build output is served as files) or an **app with a server** (`adapter: "ssr"`: a Node process that listens on `$PORT`). Sites are served on their own domain, apart from the API.

## Static

```json
"site": { "id": "web", "name": "Web", "framework": "vite" }
```

Frameworks with static presets: `vite`, `react`, `vue`, `astro`, `sveltekit` (adapter-static), `angular`, `nuxt` (generate), `nextjs` (`output: 'export'`), `analog`, `remix`, `tanstack-start`, `react-native` (Expo web), `other`. Omitted `installCommand`, `buildCommand`, `outputDirectory` take the framework's defaults; `""` means none. Single-page apps set `"fallbackFile": "index.html"`. A finished build can be uploaded with `npx zarpa deploy --site --prebuilt dist` (static only).

## Apps with a server

| Framework | Needs | `startCommand` | Output (server bundle) |
| --- | --- | --- | --- |
| `nextjs` | `output: 'standalone'` in `next.config` | `node server.js` | `./.next/standalone` |
| `sveltekit` | `@sveltejs/adapter-node` | `node build/index.js` | `./` |
| `node` | any server on `process.env.PORT` | required | `./` |

Nuxt (Nitro), React Router / Remix with SSR, Astro with `@astrojs/node` (`mode: 'standalone'`), TanStack Start, Angular SSR, Express, Fastify, Hono, Koa and NestJS run as `framework: "node"` with their start command, for example `node .output/server/index.mjs` for Nuxt and TanStack Start. `npx zarpa link` detects these and proposes the config edits.

- `staticDirectories` (`node` only, up to 8): folders of the bundle served as files at the root without the app (`dist/client`, `.output/public`, `public`). Default for a new app: `["public"]`; `[]` sends everything to the app. Files there skip the app's middleware and are public.
- Next.js serves `.next/static` and `public`; SvelteKit serves `build/client`.
- The app must listen on `process.env.PORT` within 18 s. It gets every site variable (secret ones too), plus `APPWRITE_SITE_API_ENDPOINT` (where the server reaches the API) and `ZARPA_SITE_PUBLIC_ENDPOINT` (the endpoint for browser code).
- Needs a plan with functions: the app runs like a function. Request and response bodies up to 10 MiB, no WebSockets, the plan's timeout per request.
- Requests wait up to 10 s for a free slot, then `429` with `Retry-After: 1`. Pages that make many parallel server calls need more slots.
- An app's own host-only cookies pass; it never receives Zarpa's cookies or keys.

## Builds

- Builds run on Zarpa with the site's **non-secret** variables only (secret ones never reach a build; up to 32 KiB in all) plus `ZARPA_SITE_PUBLIC_ENDPOINT`. Public values the browser needs (`NEXT_PUBLIC_*`, `VITE_*`) must be non-secret variables.
- Build memory: 4096 MB by default, shared by the processes and the in-memory `/code` folder. A Next.js 16 `next build` peaks near 2.4 GiB. To cap a bundler's heap, put it in the build command: `"buildCommand": "NODE_OPTIONS=--max-old-space-size=1536 npm run build"` , or set the public site variable `NODE_OPTIONS` to only `--max-old-space-size=<MB>` (256 to 4096; any other option is refused, and functions cannot set it).
- `/tmp` is small and `noexec`. Tools that load native addons from it fail (`@swc/core` says `set SWC_NATIVE_BINDING_CACHE`): add the non-secret variable `SWC_NATIVE_BINDING_CACHE=/code/.swc-cache`.
- An upload or build output with a live `zk_` key or `zat_` token is refused. A failed deployment carries `errorClass` and `fix` ([errors](errors.md)).

## Light sites

Hashed file names (Vite, Next.js and SvelteKit's default) are cached for a year; other JS and CSS 5 minutes. Keep images under 500 KB (WebP or AVIF, displayed size); no videos or source maps in the output. `npx zarpa deploy --site` prints what the site weighs ([traffic](traffic.md)).

## Hosts, previews, rollback

- Every site has a default host and every deployment its own preview host (pinned to it forever, `noindex`).
- `npx zarpa deploy --site --preview` builds without activating; `npx zarpa site rollback` moves the active pointer back (nothing is rebuilt); `npx zarpa site list` shows deployments; `npx zarpa site open` prints the address.
- Custom domains are web platforms of the project; an agent's addition waits for approval.

## Limits

Files: at most 20 000, no symlinks; size per plan (`site_max_bytes`). Server bundle: at most 256 MiB. Uploads: 30 000 000 bytes. Deployments kept per site: per plan; older non-active ones are pruned.
