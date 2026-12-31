# zarpa

## What it is

Command-line tool for [Zarpa](https://github.com/zarpacloud). It creates
projects from templates, applies a template's schema, deploys sites and
functions, manages domains, videos and messages, answers your users' privacy
requests, and checks a project for common security mistakes.

Apps talk to the Zarpa API at `https://api.zarpa.run/v1`. JavaScript and
TypeScript code uses [`@zarpa/sdk`](https://github.com/zarpacloud/sdk)
(`@zarpa/sdk` in browsers, `@zarpa/sdk/server` on servers). Plain HTTP
calls send `X-Zarpa-Project`, `X-Zarpa-Key` (a server key) or `X-Zarpa-JWT`
(a signed-in user):

```sh
curl https://api.zarpa.run/v1/databases/main/collections/notes/documents \
  -H "X-Zarpa-Project: $PROJECT" -H "X-Zarpa-Key: $SERVER_API_KEY"
```

The `X-Appwrite-*` header names also work.

### Compatible with Appwrite

Zarpa answers the Appwrite REST API. Apps that use the official Appwrite
SDKs keep working once pointed at `https://api.zarpa.run/v1` with a Zarpa
project id and keys; Flutter, Python, Kotlin and Swift apps use those SDKs.
`zarpa doctor --compat` lists what is served file by file, and
`zarpa import appwrite` copies a project's schema, users, teams, data, files
and code.

## Install and use

### Install

```sh
npx @zarpa/cli --help            # npm: the binary for linux x64/arm64, macOS x64/arm64 or windows x64
npm install -g @zarpa/cli        # or keep it installed
```

The npm package `@zarpa/cli` is a small launcher (the command it installs is `zarpa`). Its optional dependencies
are one package per platform (`@zarpa/cli-<os>-<cpu>`), and npm installs
only the one that matches the machine. The binary ships inside that
package: nothing runs at install time and nothing is downloaded when the
command runs. Node 18 or later.

Without npm, download the archive for your platform from the GitHub
release and check it before use, with the public key kept in this
repository (`minisign.pub`) and on the Zarpa website, never one taken from
the release itself:

```sh
minisign -Vm SHA256SUMS -p minisign.pub
sha256sum -c SHA256SUMS --ignore-missing
```

Then put `zarpa` on your `PATH`. You can also build from this repository:

```sh
cargo install --path .
```

### Set up in one step

```sh
npx @zarpa/cli setup        # or: zarpa setup
```

It leaves you signed in, your coding agents configured with the Zarpa
skills and MCP server, and (if you want) this folder linked to a project:

1. **Login.** A valid saved login is shown (organization, scopes, expiry)
   and kept; otherwise the browser login of `zarpa login` runs, with the
   same default scopes (`read, write, doctor, deploy`) and the same console
   approval. Setup never asks for more. `--relogin` forces a new login.
2. **Agents.** Claude Code, Codex, Cursor, VS Code, Zed, Gemini CLI and
   Google Antigravity are found by their command on `PATH` (`agy` or
   `antigravity` for Antigravity) or their folder in your home. Pick them
   yourself with `--claude --codex --cursor --vscode --zed --gemini
   --antigravity`, or `--all`.
3. **Configure.** It shows the plan and asks once (Enter means yes). Each
   agent gets what `zarpa agents install` writes in this folder (below).
   Claude Code and Codex also get the server in your user config with their
   own CLI, when it is installed: `claude mcp add --scope user zarpa -- npx -y
   @zarpa/cli mcp` and `codex mcp add zarpa -- npx -y @zarpa/cli mcp` (no
   shell, fixed arguments, a 60 s limit, their output not shown). When the
   CLI is not installed the command is printed for you.
4. **Link.** In an app folder that is not linked yet it offers `zarpa link`
   (`--link` runs it, `--no-link` never asks).
5. A summary and a first thing to ask your agent.

Flags for scripts and agents: `--yes` (no questions; it does not link
unless `--link`), `--dry-run` (prints the plan, writes nothing, runs
nothing; `--json` for one JSON object). Without a terminal it needs
`--yes`. It refuses to run as root (the configs would belong to root)
unless `--allow-root`, and it never edits a file owned by another user.
No token goes into any file or command line: every MCP entry runs `npx -y
@zarpa/cli mcp`, which uses your stored login. Running it again changes
nothing.

The separate steps still work: `zarpa login`, `zarpa agents install` and
the `mcp add` commands above.

### Authentication

Log in once from a browser:

```sh
zarpa login
```

The CLI prints an address and a code (and opens the browser; `--no-browser`
only prints them). Check that the console shows the same code as your
terminal, then approve. Approve only a login you started yourself. On the
approval page you can lower the scopes, pick the projects and shorten the
lifetime; nothing can be raised above what the CLI asked for, and a token
never holds `destructive`. Flags: `--scopes read,write,doctor,deploy`
(default all four), `--project <id>` (repeat for more; default: the project this folder is
linked to, else you pick the projects when approving; only you can choose
"All projects" there), `--days N` (1-90,
default 30), `--endpoint <url>`, and `--json`, which prints
`{"verificationUri", "userCode", "expiresIn"}` first, so an agent can relay
it, and the result last.

The agent token you get is saved in the OS credential store (macOS Keychain,
Windows Credential Manager, the Linux Secret Service). Where none answers
(headless Linux, WSL, containers) it goes to
`~/.config/zarpa/credentials.json`, mode 0600 in a 0700 folder; zarpa refuses
that file when it is a link, another user's or readable by others.
`ZARPA_CREDENTIALS_STORE=keychain|file` forces one. The token is never
printed, never written to a project folder and never part of `--json`
output. The login's details (organization, token id, scopes, projects,
expiry) go to `~/.config/zarpa/config.json` for `whoami` and expiry warnings.

```sh
zarpa whoami [--offline] [--json]   # which token, organization, scopes, projects, expiry
zarpa logout [--local]              # revoke the token (and the keys it minted) on the engine, then forget it
```

Logging in makes that engine the trusted one (see below) and revokes your
previous login there: one token per engine. A saved login is only ever sent
to the engine it was made for. Fewer than 7 days left prints one warning;
after it expires, run `zarpa login` again. `zarpa mcp` uses the same login,
so agent configurations carry no token:
`claude mcp add zarpa -- npx -y @zarpa/cli mcp`.

Besides the engine's tools, `zarpa mcp` adds four that read the disk, only
below the folder it started in: `deploy_dir` (deploy a function folder,
scanned for keys first), `doctor_local` (that key scan), `link_dir` (the
`zarpa link` plan; with `apply` and `project` it links, using the login the
server already has and never opening a browser) and `compat_scan` (the
`zarpa doctor --compat` report as compact JSON).

CI and scripts set `ZARPA_TOKEN` to an agent token made in the console
instead; it is used before a saved login. There is no token flag. A token
acts with at most the role of the member who approved it.

```sh
export ZARPA_TOKEN=zat_...
```

### Which engine gets the token

The token goes to the first of these that is set:

1. `--endpoint <url>`
2. `ZARPA_ENDPOINT`
3. `{"endpoint": "<url>"}` in `$XDG_CONFIG_HOME/zarpa/config.json` (default
   `~/.config/zarpa/config.json`), which `zarpa login` writes
4. `https://api.zarpa.run` (the hosted service, coming soon; until then pass
   `--endpoint` or set `ZARPA_ENDPOINT` to your own engine)

A project folder never chooses the engine. When `.zarpa/project.json` names
a different engine, the command refuses and sends nothing. Don't work around
this by exporting `ZARPA_ENDPOINT` to whatever a repository says. Pass
`--endpoint` only for an engine you trust. Plain `http://` is accepted only
for `localhost`, `127.0.0.0/8` and `::1`.

### Commands

```sh
zarpa setup [--yes] [--dry-run --json] [--link | --no-link]   # login + agents + MCP + link in one step
zarpa login | logout | whoami     # see Authentication
zarpa env set NAME [--site <id> | --function <id>]   # value typed hidden or piped; never an argument
zarpa env list | pull [--with-project] | unset NAME # names only; pull writes public values (and the project's endpoint and id) to .env.local
zarpa env generate NAME [--kind hex:32] [--scopes a,b] [--overwrite [--yes]]   # the engine makes the value; only kind, length and fingerprint are shown
zarpa keys create --name <n> --scopes a,b --env-file .env.local [--var SERVER_API_KEY] [--expires 90d]   # a key written only into the file (0600, git-ignored)
zarpa link [DIR] [--project <id> | --new <name>] [--root apps/web] [--yes] [--dry-run --json]
zarpa validate [PATH] [--template] # check a zarpa.json manifest (default ./zarpa.json); --template needs the template fields
zarpa templates [--json]          # list the available templates
zarpa init --template <id>        # a new app folder and project from a template
zarpa init --resume               # finish an init that stopped (run inside its folder)
zarpa deploy --schema             # apply zarpa.json's schema to the project, then run the doctor
zarpa deploy --functions          # create/update zarpa.json's functions, upload their code, wait for the build
zarpa deploy --site               # publish zarpa.json's site, static or with a server (built by the engine)
zarpa deploy --site --prebuilt dist [--preview]   # upload a finished static build; --preview keeps the live one
zarpa site list | rollback [--to <id>] | open [--deployment <id>] [--no-browser]
zarpa domains list [--site <id>] [--status s] [--search text] [--wildcard] [--json]  # your own domains, their status and what is missing; see Custom domains
zarpa domains add <domain>… [--file <path>] [--site <id>]  # connect app.mitienda.com, mitienda.com or *.tiendas.com; prints the DNS records to create
zarpa domains verify <domain>               # check the DNS now; exit 1 until the domain is verified
zarpa domains remove <domain> [--yes]       # a live domain asks first
zarpa domains events [--after <id>] [--json]  # what happened to the domains: connected, verified, failing, failed, removed
zarpa github connect [--repo owner/name] [--branch B] [--root DIR] [--no-previews] [--silent]   # see Deploying from GitHub
zarpa github status | disconnect [--site <id> | --function <id>] [--json]   # the link and the last 5 deployments
zarpa github deploy [--branch B] [--no-wait]  # deploy the tip of the branch now and wait for the address
zarpa doctor [--json]             # engine findings plus keys found in the repo or the bundle, and the local build's traffic findings
zarpa usage [--org <id> | --project <id>] [--json]   # this month's usage against the plan limits and the renewal date
zarpa doctor --compat [--json]    # Appwrite, Supabase and Firebase use, file by file, and a migration plan
zarpa import appwrite --endpoint <url> --project <id> [--only schema,users,teams,data,files,code] [--dry-run] [--yes] [--resume]
                                  # key from APPWRITE_API_KEY, a hidden prompt or stdin; users keep their password hashes
zarpa import appwrite ... --collections <db>/<collection>,<db>   # large collections first, with the app still running;
                                  # then --resume brings their changes and the rest
zarpa import supabase [--only users,tables] [--ca supabase-ca.pem] [--dry-run] [--yes]   # URL from SUPABASE_DB_URL, read-only
zarpa import firebase --users users.json [--rules firestore.rules] [--dry-run] [--yes]  # signer key from FIREBASE_HASH_KEY
zarpa site download [--deployment <id>] [--out <dir>] [--archive]   # a deployment's code into a new folder
zarpa fn download <id> [--deployment <id>] [--out <dir>] [--archive]
zarpa schema diff [--json]        # missing, changed and extra schema items; exit 1 when they differ
zarpa schema prune [--yes]        # remove what zarpa.json lacks (with an agent token: one approval each)
zarpa db snapshots [--json]       # the nightly snapshots and the one taken before each approved destructive change
zarpa db restore --snapshot <id> [--yes]   # type the project id to confirm; restoring to a moment is not available
zarpa db restore status [<id>] | undo <id> | cancel <id>   # pause, report; undo within 7 days; cancel one still queued
zarpa videos list | get <id> | renditions <id> [--add 480p]   # see Videos
zarpa videos create <bucket>/<file> [--profiles 360p,720p] [--output cmaf]
zarpa videos captions add <id> <file.vtt|.srt> --lang spa [--default]
zarpa videos player <id> [--jwt] [--start 1m30s] [--autoplay] [--muted]
zarpa videos delete <id> [--yes]
zarpa agents install [--claude] [--codex] [--cursor] [--antigravity] [--all] [--dir .]   # see Agents
```

Run `zarpa <command> --help` for every flag.

`init` runs these steps in order:

1. Checks the template, and that the engine offers everything the template
   needs.
2. Copies the files.
3. Creates the project.
4. Registers `localhost` as a web platform.
5. Applies the schema, then the room rules and platforms the template
   declares (the same additive step as `zarpa deploy --schema`).
6. Loads the demo data: seed users, then seed teams and their memberships,
   then documents. In documents, `@now[±<n>(d|h|m)]` and
   `@today[±<n>d][@HH:MM]` (UTC day grid) become dates at load time, and
   `$createdAt`/`$updatedAt` are kept as given. Any string that starts with
   `@today` must be a valid token, so literal text such as "@today's menu"
   cannot be seeded. A seed user that already existed, and that this folder
   did not create, is not added to its seed teams and does not get its seed
   `labels` (a warning says so). Seed users may declare `labels` (at most
   20, each 1-36 letters or digits, e.g. `admin`), set with the project
   key; users can never set their own labels. They are set when the user is
   created, and again on `--resume` only if the seed's labels changed since
   zarpa last set them (recorded in `.zarpa/credentials.json`), so labels
   you removed in the console are not put back.
7. Mints the app's server key.
8. Writes `.env.local`. When it writes the server key, a `ZARPA_API_KEY`
   line (the key's old name) is replaced by `SERVER_API_KEY`, with a note.
9. Runs `npm install`, with every `ZARPA_*` variable removed from its
   environment.
10. Runs the doctor.

If a step fails after the project exists, `init` prints the
`zarpa init --resume` command. That command finishes the remaining steps
and never creates a second project. `deploy --schema` is additive only: it
never deletes or alters existing attributes or indexes, and it never loads
demo data.

#### Linking any app folder

`zarpa link` makes a folder you already have a Zarpa project folder. It
reads the folder (never runs it) to find the framework, whether the app is
static or has a server, the install, build and start commands, the runtime,
and the variables the code reads. A Bun app (a bun lockfile, `bunfig.toml`,
`elysia`, `@types/bun`, a start script that runs `bun`, or the `Bun.` APIs
in the code) builds and runs on `bun-1.4` with `bun` commands; with
Playwright or Puppeteer among its dependencies, on `bun-1.4-browser`. Any
other app runs on `node-22`. Config changes the app needs (for example
`output: 'standalone'` in `next.config.*`, the Node adapter of SvelteKit or
Astro, listening on `PORT`) are shown as a diff and written only when you
answer `y` or pass `--yes`, never to files with uncommitted git changes
unless you pass `--allow-dirty`. `--dry-run --json` prints the plan and
writes nothing.

It then picks the project (`--project`, `--new <name>`, or the one your
login reaches; without a login it starts one for this folder), writes
`zarpa.json` (schema version 2; an existing file only gets a missing
`site` or `variables`), `.zarpa/project.json` and `.gitignore` lines for
`.zarpa/` and `.env` files, and adds `localhost` as a web platform. When
the folder has no git repository it creates one and commits everything with
your own `git config user.name`/`user.email`; without an identity the
repository is created with nothing committed. `zarpa init` does the same
for a new template folder.

#### Variables, rooms and platforms (schema version 2)

`zarpa.json` version 2 declares the site's and functions' `variables`
(names, never values, except a public `default`), function `scopes`, room
rules (`rooms`) and `platforms`. `zarpa deploy --site`/`--functions` checks
every declared variable before uploading anything: `generate` values are
created once by the engine and never rotated (`hex:N`, `base64url:N`, `uuid`,
`password:N`, `ed25519`, `rsa:<bits>`, or `apikey` with `scopes`; the value
never reaches the CLI, and an older engine gets a CLI-made value only for the
legacy `hex32`/`base64url32`), `from` values are filled in by zarpa
(endpoint, project id, site URL, the publishable key, a server key minted
for the app), `sameAs` variables share one value, and a required variable
without a value stops the deploy with the `zarpa env set` command to run.
Secret values are typed by a person (`zarpa env set NAME` prompts with the
typing hidden, or reads a pipe) and never printed, listed or written to a
file. `zarpa deploy --schema` also applies the room rules (created or
brought in line, never deleted) and the platforms; a new web platform
added with an agent token waits for an owner's or admin's approval. (Custom
domains, `zarpa domains`, need an approval only to remove a verified
one.) A function
asking for a sensitive scope (for example `users.read`) also waits for
approval: the deploy says so and goes on with the next one. A folder that
was never linked stops with `Fix: zarpa link` (or runs it, in a terminal).

#### Game rooms, matchmaking and leaderboards (schema version 2)

A room rule with `worker` is authoritative: `"worker": "rooms/match.ts"`
names the game module, and `deploy --functions` deploys it as a function
(`room-<id>` unless `function` says otherwise; `runtime` `bun-1.3` by
default or `node-22`; `memory` 512, 1024 or 2048) from its folder (or
`path`), exactly like the entries of `functions`, except that no role may
execute it and it has no URL. `deploy --schema` then creates or updates the
rule (`authority: "worker"`, `workerFunction`, `tickHz`, `sendHz`,
`aoiRadius`, `inputSchema`, `ticketRequired`, `listed`), the
`leaderboards` and the `matchmaking` queues, after the workers when both
flags run. Like room rules, queues and leaderboards are never deleted.

Variable names follow the engine's rule, checked by `zarpa validate` (and
`zarpa env set`) before anything is deployed: 1 to 255 letters, digits and
`_`, not starting with a digit, and none of the names the platform reserves,
in any case: the prefixes `APPWRITE_`, `ZARPA_` and `OPEN_RUNTIMES_`, and
`NODE_OPTIONS`, `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, `ALL_PROXY` and
`NODE_USE_ENV_PROXY`. Name the app's server key `SERVER_API_KEY` (with
`"from": "serverKey"`), not `ZARPA_API_KEY`. One exception: a site may set
`NODE_OPTIONS` (exactly that name, `"secret": false`) to give its builds more
Node heap, and only to `--max-old-space-size=<MB>` with MB from 256 to 4096;
functions keep it reserved.

The optional `traffic` block sets who may load the project's public files and
videos (`publicReferrers`: `any` or `platforms`, `allowedOrigins`,
`allowEmptyReferer`) and how much one address may download a day
(`clientShare`: 0.5 to 10 percent of the plan's monthly traffic, or `off`).
`zarpa validate` checks it now. `zarpa deploy` does not apply it: nothing is protected by
this block until the console's traffic settings apply it, once they are available.

#### Usage and limits

Monthly limits (traffic, requests, active users, storage, function
executions, realtime messages) belong to the organization. `zarpa usage`
shows this month's use of each, the renewal date (the 1st, 00:00 UTC) and,
for a resource that stopped, what to do (with its fix id). Commands that talk
to the engine print one line when something is at 80 % or more, at most once
every 10 minutes and only from a cached check (silent when the engine cannot
be reached); `ZARPA_NO_USAGE_WARNING=1` turns it off. `zarpa deploy --site`
prints what the site's files weigh (in all and gzipped), the five largest,
and images over 500 KB, video files and source maps to fix.

#### Which project a folder acts on

`deploy`, `doctor` and `init --resume` act on the project that
`.zarpa/project.json` names only when you chose that project for this
folder. Project ids are public, so a cloned repository could ship a
`project.json` that names someone else's project. Your choices live outside
every project, in `$XDG_CONFIG_HOME/zarpa/projects/<projectId>.json` (mode
0600). A choice is recorded in two cases:

- when `zarpa init` creates the project in the folder;
- the first time you name the project yourself, with `deploy --project <id>`
  or `init --resume --project-id <id>`, after the engine confirms the
  project exists. zarpa says so when it records the choice.

A choice names the folder by its path and its identity on disk.

`doctor --project <id>` only reads the project and records nothing.

In any other folder (a clone, a copy, a starter someone sent you, or a
folder deleted and re-created at the same path), the command stops before
sending anything. The project it names may well be yours: project ids are
public. Passing `--project` there applies **that folder's** `zarpa.json`
(and, on resume, its demo data) to your project, so pass it only for a
folder you created yourself.

### Files in a project folder

- `.env.local` (mode 0600) holds the endpoint, project and database ids,
  the server key (`SERVER_API_KEY`) and the demo login. Next.js reads it.
- `.zarpa/project.json` holds the engine, project and organization the folder
  belongs to.
- `.zarpa/credentials.json` (mode 0600) holds the generated demo passwords
  and the server key, bound to the project.

`init` adds `.env*.local` and `.zarpa/` to the project's `.gitignore`. Never
commit either of them.

### Deploying code (functions and sites)

`deploy --functions` and `deploy --site` need an agent token with the
`deploy` scope, for a member who is a developer or above. Without it the
command stops before writing anything and says so (exit 2).

`deploy --functions` handles each entry of `functions` in `zarpa.json`:

1. checks the runtime against the ones the engine serves (`node-22`,
   `bun-1.5`, `bun-1.4`, `bun-1.4-browser` with headless Chromium, and
   `bun-1.3`); an
   unknown one is exit 2 with the list;
2. creates the function, or updates it when `name`, `runtime`, `execute`,
   `events`, `schedule`, `timeout`, `entrypoint` or `commands` differ. The
   settings `zarpa.json` does not manage (enabled, logging, scopes,
   retention) are kept;
3. packs its `path` folder and uploads it in 5 MiB chunks;
4. waits for the build, prints the log tail if it fails (exit 1), and makes
   the build the active deployment;
5. prints the function's URL.

`deploy --site` publishes the `site` entry of `zarpa.json`:

```json
"site": { "id": "web", "name": "Web", "framework": "vite" }
```

Optional fields are `installCommand`, `buildCommand`, `outputDirectory` and
`fallbackFile`. Any field you leave out takes the framework's default, and
`""` means none. Without `--prebuilt`, the project folder is uploaded as the
source and the engine builds it. A framework with nothing to build (`other`)
needs `--prebuilt <folder>`, so that a project folder is never published
as it is. `--prebuilt` uploads a finished build. It must be inside the
project folder, and it is published as soon as the upload completes.
`--preview` builds the deployment without activating it. The command
prints the site's default address and the deployment's own preview address.
`zarpa site list` shows the deployments, `zarpa site rollback` activates
the previous ready one (only a pointer moves), and `zarpa site open` prints
the address and opens it.

A site can also be an app with a server: set `"adapter": "ssr"` with the
framework `nextjs` (Next.js `output: 'standalone'`), `sveltekit`
(`@sveltejs/adapter-node`) or `node` (any server listening on `$PORT`):

```json
"site": { "id": "web", "name": "Web", "framework": "nextjs", "adapter": "ssr" }
```

`adapter` defaults to `static`. `node` exists only with `ssr` and needs a
`startCommand` (for example `"node server.js"`). The defaults are:

| Framework | `startCommand` | `outputDirectory` (the server bundle) |
|---|---|---|
| `nextjs` | `node server.js` | `./.next/standalone` |
| `sveltekit` | `node build/index.js` | `./` |
| `node` | required | `./` |

Install and build commands default to `npm install` and the framework's
build (`node` builds nothing).

`buildRuntime` chooses the runtime that builds and runs the site:
`node-22`, `bun-1.5`, `bun-1.4`, `bun-1.4-browser` or `bun-1.3`. On a Bun runtime the
engine's defaults install with `bun install` and start SvelteKit with
`bun build/index.js` and Next.js with `bun server.js`; `node` is linked to
`bun` there. `bun-1.4-browser` adds headless Chromium at
`$ZARPA_CHROMIUM_PATH` (Playwright needs
`executablePath: process.env.ZARPA_CHROMIUM_PATH`; Puppeteer finds it
alone); give it 1 GB of memory or more. Left out, a new site gets the
detected runtime and an existing one keeps its own. `"appKind": "worker"`
declares a background process that never listens on `$PORT` (`ssr` with a
`startCommand`, kept always-on); the default is `web`. A `startCommand` with the `static` adapter
is refused, and so is `ssr` with a static-only framework. The engine must
have the `site-apps` capability, and the project's plan must include
functions, because the app runs like a function. An app with a server is
always built by the engine, so `--prebuilt` is refused for it. Its output
folder is the server bundle, which is never served as files; only the
framework's static folders are public (`.next/static` and `public` for
Next.js, `build/client` for SvelteKit). The output can therefore be the
project folder (`./`), and the upload rules below still leave out
`.zarpa/`, `.env*` and the other secret files.

A `node` app chooses its own static folders with `staticDirectories`. Each
is a folder of the bundle, and its files are served at the site's root
without reaching the app. Up to 8 plain relative paths are allowed, for
example `["public"]`. The bundle root, `..`, `node_modules` and a folder
inside another are refused, as is the field on any other framework. When
you leave it out, a new app gets `["public"]` and an update keeps the
current list. Every file under those folders is public, and the app's
middleware (auth, headers) never sees those requests. To route everything
through the app, set `"staticDirectories": []`.

Against a dev engine on its own port (for example `http://localhost:8796`),
the printed site and function addresses carry that port.

What is uploaded is read once. The key scan reads those same bytes, and the
archive is built from them. Upload rules:

- some files are never uploaded, at any depth (names compared without
  case): `.git` and `node_modules`, and secret files (`.zarpa/`, `.env*`,
  `.npmrc`, `.pypirc`, `.netrc`, `.git-credentials`, `*.pem`, `*.key`,
  `*.p12`, `*.pfx`, `id_rsa*`, `id_ed25519*`, `.aws/`, `.ssh/`,
  `.docker/config.json`). The output lists the secret files it left out;
- a `--prebuilt` folder that is the project folder, or that holds
  `zarpa.json` or `.zarpa/`, is refused. So is an `outputDirectory` of
  `./` for a build. Point either one at the build output, e.g. `dist/`;
- a symbolic link stops the upload, and so does a function `path` or
  `--prebuilt` folder that leads outside the project;
- a secret in any file to upload blocks the upload (exit 1). The error
  names the file, line and kind, never the value. Secrets are Zarpa keys,
  agent tokens, npm tokens (`npm_`), GitHub tokens (`ghp_`, `github_pat_`),
  AWS access keys (`AKIA`) and private key headers. The engine scans the
  published files again;
- an upload sent in chunks that stops halfway is deleted on the engine
  (best effort). This happens when a chunk fails, on Ctrl-C and on SIGTERM.
  Without it, the engine would keep the upload's slot for 24 hours.

### Deploying from GitHub

Link a site (or a function) to a GitHub repository and every push to its
production branch is built and published by Zarpa, with a preview for each
pull request, the result shown on the commit in GitHub, and the preview
removed when the pull request closes.

Connecting the GitHub account is done once per organization by an owner or
admin in the console (organization settings): it installs the Zarpa app on
the GitHub account or organization that owns the repositories. After that:

```sh
zarpa github connect            # inside the repository: origin remote, the repository's default branch, current folder
zarpa github connect --repo acme/web --branch main --root apps/web
zarpa github status             # repository, branch, folder and the last 5 deployments
zarpa github deploy             # deploy the tip again later (connect already queued the first); --branch, --no-wait
zarpa github disconnect         # what is published stays online
```

- `connect` takes its defaults from git: the `origin` remote on GitHub (SSH
  or HTTPS), the repository's default branch (another branch checked out
  only gets a note: `--branch` chooses the production branch) and
  the folder you run it in, inside the repository, plus `site.root` of
  `zarpa.json`. The remote's address is never printed: it may hold a
  token. `--no-previews` turns pull request previews off; `--silent`
  leaves no comment on pull requests (the commit status still shows).
- When no GitHub account connected to the organization can see the
  repository, `connect` exits 2 with the fix `github_app_not_installed` and
  the console page where an owner or admin installs the app.
- Linking publishes the branch at once: the first deployment is queued
  when the link is made (`zarpa github status` follows it), so there is no
  need to run `deploy` after `connect`.
- With an agent token, linking a repository waits for an owner or admin to
  approve it in the console, and the branch is published as soon as it is
  approved: `connect` prints the approval id and exits 0. The approval
  applies only when the token belongs to an owner or admin (a developer's
  ends as failed). Deploying and disconnecting are direct. Every write needs the `deploy`
  scope.
- `deploy` exits 0 once published, printing the address and the preview;
  1 when the deployment fails, with the engine's fix and the last lines of
  the build log. Pull requests from forks are never built.
- The target is the site of `zarpa.json`, or `--site <id>` / `--function
  <id>`. An engine that does not deploy from GitHub exits 3. Messages follow
  `LANG` (Spanish or English), and so does what Zarpa writes on GitHub for
  a link made from the CLI.

### Videos

`zarpa videos create media/intro-mp4 --profiles 360p,720p` makes a video
from a file already in the `media` bucket and queues one rendition per
profile; the engine encodes them in the background.
`zarpa videos renditions <id>` prints one line per rendition
(`720p cmaf ready 4.2MB`, `1080p cmaf processing 37%`); `--add 1080p`
queues more first. The output is `cmaf` unless `--output hls|dash` says
otherwise.

Profile names are profile ids. Every project starts with `360p`, `720p` and
`1080p`. The other presets (`480p`, `1440p`, `2160p`) are created in the
console (Videos > Profiles); when a project lacks one, the error gives its
exact size and bit rates. The CLI never changes profiles.

`zarpa videos captions add <id> es.vtt --lang spa` uploads the file to the
video's bucket (or `--bucket <id>`) and adds the track (WebVTT or SubRip,
UTF-8, at most 2 MB).

`zarpa videos player <id>` prints the hosted player's address. Its host is
a setting of the server: pass `--player-host <host>` or set
`ZARPA_VIDEO_PLAYER_HOST`. For a private video, `--jwt` reads a viewer's
JWT (from `account.createJWT()`) at a hidden prompt or from stdin, never as
an argument, and puts it after `#`: browsers never send the fragment to a
server, and the player removes it from the address bar.

`zarpa videos delete <id>` asks first. Without a terminal it needs `--yes`
(exit 2 otherwise). The source file stays in its bucket.

`zarpa doctor` also reports video findings (a public video from a private
file, a missing source, profiles that only upscale, failed encodes).

### Custom domains

`zarpa domains add app.mitienda.com` connects your own domain to the
project's site (`--site <id>` when the project has several) and prints the
DNS records to create where the domain's DNS is managed: a TXT record that
proves the domain is yours, and a CNAME that points a subdomain to the
site. A root domain (`mitienda.com`) gets A and AAAA records instead (an
ALIAS, ANAME or flattened CNAME to the printed target works too). A pasted
address (`https://app.mitienda.com/`) is fine: only its host is used.

Zarpa checks the records every few minutes for 7 days.
`zarpa domains verify <domain>` checks them now: it exits 0 once the
domain is verified, and 1 while it is not, saying what is missing (the TXT
record is not visible yet, the domain points somewhere else, ...). With
`--json` it prints the domain and the exit code still says whether it is
verified. HTTPS is set up on the first visit.

The TXT record is only needed for that first verification: you may delete
it afterwards. Zarpa keeps checking where the domain points; if it stops
pointing to the site, the project's owners are warned, the domain is
disconnected after a few failed checks, and it comes back by itself
within 7 days once its DNS points to the site again (`zarpa domains list`
shows it).

A domain connected on another Zarpa account can still be added: whoever
publishes their own TXT record (with the other account's one gone) gets
it when they verify; while the other account's TXT record is still
published, `verify` answers that the domain is taken.

Where the engine offers a single record, a subdomain needs only one
CNAME (to a name made for that domain alone): it proves the domain is
yours and points it to the site. The TXT record plus a CNAME to the site
stays printed as the alternative for DNS providers that flatten or proxy
CNAME records.

#### Many domains (apps that host their customers' domains)

`zarpa domains add a.com b.com …` or `zarpa domains add --file
dominios.txt` connects many names at once (one per line in the file;
empty lines and `#` comments are skipped), 100 per request, and prints
one line per name: `created` with its records, `exists` (already in the
project), `invalid`, `limit` (the plan's limit) or `error`. It exits 1
if any name could not be connected; running the same file again only
adds what is missing. `--strict` makes a name prove itself with its own
record even when the site has a brand target (use it for a name that
moves from one of your customers to another); `--target` marks a domain
of yours (`sites.miapp.com`) as that brand target, so your customers'
domains can point to it with one CNAME.

`zarpa domains add '*.tiendas.com'` connects a wildcard: every name one
level under it shows the site with no record per name. It needs two
records (the printed CNAME for `*.tiendas.com` and the `_acme-challenge`
CNAME that lets Zarpa issue one HTTPS certificate for all the names);
HTTPS is ready a few minutes after it is verified. A name connected on
its own wins over the wildcard. Quote the `*` in your shell.

`zarpa domains events` lists what happened to the project's domains
(connected, verified, failing, failed, removed; kept for 30 days), oldest
first, and ends with the `--after <id>` to pass next time; `--json`
prints `{"events", "nextAfter"}` for a script that polls.

`zarpa domains list` shows every domain with its site, status, what is
missing and the last check, page after page; `--status`, `--search`
(part of the name), `--wildcard` and `--site` narrow it. `zarpa domains remove <domain>` disconnects
one; a verified domain is live, so it asks first (`--yes` for scripts,
exit 2 without it when nobody can answer). With an agent token, removing a
verified domain waits for an owner or admin to approve it in the console.

How many domains a project can connect depends on the plan; at the limit
the error says how many are in use and how to free one. An engine that
does not offer custom domains exits 3.

### Messages: resend, retry, SMS and WhatsApp

`zarpa messages` covers email, SMS and WhatsApp messages of a project.
Message bodies are never printed, and addresses and numbers are shortened
(`a***@example.com`, `+593*****4567`); `--json` prints the engine's answer,
still without bodies.

```sh
zarpa messages list --channel sms --status failed   # newest first; --limit 50 by default
zarpa messages resend <id> [--only failed|all]      # a new message linked to the original
zarpa messages retry --ids m1,m2 --yes              # one line per message, 100 per request
zarpa messages retry --channel email --since 2026-12-01 --yes
zarpa messages why ana@example.com                  # why it gets nothing, and what lifting it means
zarpa messages test <providerId> --to +593991234567 # one real message through an SMS or WhatsApp provider
```

A resend is a new send: it counts toward today's limit and respects the
pause and suppressions, and the recipients left out are listed. A failed
message has at most one retry on its way, so running `retry` twice never
sends twice. `retry` asks first on a terminal and needs `--yes` elsewhere
(exit 2 without it); it exits 1 when any message was not retried, with the
reason on its line. A message can be resent only while its content is kept
(7 days by default, set in the project's messaging settings).

### Privacy requests of your app's users

`zarpa privacy` answers your users' requests under LGPD, GDPR, LOPDP or
CCPA. Your users delete their own account from your app (the SDK's
`privacy.deleteAccount`); there is no command that deletes accounts or
organizations.

```sh
zarpa privacy show                         # grace period, recent sign-in, files, declared collections
zarpa privacy pending  --key-env ADMIN_KEY # users waiting to be deleted, and when
zarpa privacy restore <userId> --yes       # cancel a deletion: they keep their account
zarpa privacy erasures --key-env ADMIN_KEY # deletion records (a hash of the id, when, how many rows)
zarpa privacy erasures --verify <userId> --key-env ADMIN_KEY   # exits 1 when there is no record
zarpa privacy export <userId> -o ana.json --key-env ADMIN_KEY  # every page, in a new file only you can read
                                           # (--json prints it instead; nothing else goes to the terminal)
```

Reading users' data (`pending`, `erasures`, `export`) needs a project key
with `users.read`: the session key of an agent login never reads it. Create
such a key in the console, put it in an environment variable and name the
variable with `--key-env` (the key itself is never an argument). `restore`
needs `users.write` and asks first like `retry`.

### Agents

`zarpa agents install` teaches coding agents about Zarpa in this project
folder (`--dir`, default `.`):

| Client | Flag | What it writes |
|---|---|---|
| Claude Code | `--claude` | `.claude/skills/zarpa*/`, the `zarpa` server in `.mcp.json` |
| Codex | `--codex` | `.agents/skills/zarpa*/`, the `AGENTS.md` block; prints `codex mcp add zarpa -- npx -y @zarpa/cli mcp` |
| Cursor | `--cursor` | `.agents/skills/zarpa*/`, `.cursor/rules/zarpa.mdc`, `.cursor/mcp.json`, the `AGENTS.md` block |
| VS Code | `--vscode` | `.vscode/mcp.json`, the `AGENTS.md` block |
| Zed | `--zed` | `.zed/settings.json` (`context_servers`), the `AGENTS.md` block |
| Gemini CLI | `--gemini` | `.gemini/settings.json`, the `GEMINI.md` block |
| Google Antigravity | `--antigravity` | `.agents/skills/zarpa*/`, `.agents/mcp_config.json`, the `AGENTS.md` block |

Without a flag it writes for Claude Code, Codex and Cursor, plus VS Code,
Zed and Gemini CLI when their folder exists, and Antigravity when
`.agents/mcp_config.json` or `.agent/` exists; `--all` writes for all seven.

Antigravity (IDE, App and `agy` CLI) reads the workspace
`.agents/mcp_config.json` next to its global `~/.gemini/config/mcp_config.json`;
zarpa only writes the workspace one, so the server is on for this folder. To
have it everywhere, add the same `zarpa` entry to the global file. On macOS
the app may not see your shell's `PATH`: if the server does not start, put
the full path of `npx` (`which npx`) in `command`.

- It prints the plan and asks first. Without a terminal it needs `--yes`
  (exit 2 otherwise); `--dry-run` (with `--json`) only prints the plan.
- No file gets a token: every MCP entry runs `npx -y @zarpa/cli mcp`, which uses
  your `zarpa login`.
- Nothing outside the folder is written, and nothing through a symbolic
  link (one anywhere on a target's path stops the whole install).
- A changed file you own gets a copy first, in `.zarpa/backups/<path>`
  (git ignores that folder, so a backup of a config holding another
  server's key is never committed). A rewritten file keeps its permissions;
  an MCP config it creates is readable only by you.
  `AGENTS.md` and `GEMINI.md` change only between `<!-- zarpa:start -->` and
  `<!-- zarpa:end -->`. A config that already has a `zarpa` server, or that
  is not plain JSON (comments), is left as it is; a `zarpa` server that
  runs something else is reported, with both commands.
- Running it again changes nothing. The skills are the ones built into this
  CLI, so they match the commands it has.
- A file owned by another user is never edited.
- `zarpa setup` runs it for the agents it finds, together with the login
  and each agent's own `mcp add`.

### The app's server key

`init` mints `SERVER_API_KEY` with exactly the scopes the template's
`serverKey.scopes` lists: data (`documents.*`, `rows.*`, `files.*`) and,
only when the template asks for them, `teams.*`. Never schema, users,
sessions or buckets. A teams key adds only existing project users to a
team (it cannot create users), and it shows members' names and emails. This
key is for local development: it is minted through your agent token, within
your role, and **bound to that token**. It lasts 90 days, and revoking the
token (`zarpa logout`), removing its member, or demoting that member below
developer deletes it.

A deployed app has **its own key**. For a variable with `"from": "serverKey"`,
`zarpa deploy` asks the engine for a key with the same scopes that only the
variable holds. It never expires, it does not depend on who deployed the
app, and it is deleted with its variable, site or function. An owner or admin
of the organization approves it in the console the first time; deploy prints
the link and goes on, and the app gets the key when it is approved, with no
new deploy. Deploying again before that reuses the same request. The request
belongs to the login that made it: `zarpa logout` before the approval cancels
it, and the next deploy asks again. Once approved, the key outlives the login.

A variable that holds a key from an older `zarpa deploy` is kept, and deploy
says so. `zarpa env generate SERVER_API_KEY --site <id> --overwrite` replaces
it; the kind and the scopes come from `zarpa.json`.

### Errors and fixes

Errors the CLI can explain end with a `Fix:` line; with `--json` they are
`{"error": {"type", "message", "fix": {"id", "kind", "summary", "command"}}}`.
The `id` is stable (for example `project_not_linked`, `variables_missing`,
`choose_project`, `choose_root`, `choose_site`, `project_out_of_reach`,
`device_code_expired`) and `kind` says what to do: `run` a command,
`relogin`, `edit_file`, `set_variable` or use the `console`. Ids the engine
also returns mean the same thing there.

An engine's fix is shown only in parts that are safe to act on: a link
only on the engine's own origin (or the console you name in
`ZARPA_CONSOLE_URL`), https except on this machine; a file only as a
relative path inside the project; a command only when it is a plain
`zarpa` command.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Runtime error (network, engine, files), critical/high doctor findings, a failed build, a key in the files to upload, a domain `zarpa domains verify` could not verify yet, a message `zarpa messages retry` did not retry, or a user `zarpa privacy erasures --verify` finds no record for |
| 2 | Usage error, invalid manifest, untrusted endpoint, a project folder you did not choose, a runtime the engine does not run, or a token without the `deploy` scope |
| 3 | The engine lacks a capability the template (or the command, such as `zarpa videos` or `zarpa domains`) requires |
| 4 | Applying the schema would need a destructive change |

## Test locally

Rust 1.94 or later (the version is pinned in `rust-toolchain.toml`). From a
clone of this repository:

```sh
cargo build                      # target/debug/zarpa ($CARGO_TARGET_DIR/debug/zarpa when that is set)
cargo test                       # unit tests, and every command against a mocked engine
target/debug/zarpa --help
scripts/check.sh                 # fmt, clippy -D warnings, tests, npm package smoke (Linux)
```

The tests never reach the internet: each command runs against a local mock
of the engine (the live tests in `tests/live.rs` are skipped unless you
point them at an engine). To try the CLI against a real engine, run one locally (see
the engine's README) and pass `--endpoint http://localhost:<port>`.

```sh
scripts/live-test.sh <engine-checkout>   # live tests against a throwaway engine dev stack
scripts/release.sh --builder zigbuild    # release archives, SHA256SUMS and npm packages in dist/<version>
```

`scripts/release.sh` builds on this machine and never publishes. It
prints the `npm publish` commands and the files for the GitHub release. The
`cargo` builder needs each target and its linker. `zigbuild`
(cargo-zigbuild) cross-compiles all five platforms from Linux. Run
`scripts/release.sh --help` for the options. There is no hosted CI.

## License

MIT. See [LICENSE](LICENSE).

## Links

- This repository: [github.com/zarpacloud/cli](https://github.com/zarpacloud/cli) (issues welcome).
- The TypeScript SDK: [github.com/zarpacloud/sdk](https://github.com/zarpacloud/sdk).
- App templates: [github.com/zarpacloud/templates](https://github.com/zarpacloud/templates).
- Skills and guides for coding agents: [github.com/zarpacloud/skills](https://github.com/zarpacloud/skills).
- Everything else: [github.com/zarpacloud](https://github.com/zarpacloud).
